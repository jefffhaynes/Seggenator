//! Firmware files the app hands to the debug server.
//!
//! `flash.program` and `session.load_image` take a path that the debug server opens, but a
//! browser never reveals where a file the person picked lives. The app therefore sends the
//! file's bytes to `POST /files?name=<file name>` and passes the path in the answer to those
//! methods. The files live in a directory of their own under the system's temporary
//! directory, which only this user can open, and are removed when the server stops.
//!
//! The debug server must be able to open these paths, which holds for the in-process API and
//! for a `dseg daemon` that the same user runs on the same machine.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

/// Largest file the app may send. Firmware ELFs with debug information run to tens of
/// megabytes.
pub(crate) const MAX_FILE_BYTES: usize = 256 * 1024 * 1024;

/// Longest file name kept, in bytes.
const MAX_NAME: usize = 96;

#[derive(Debug)]
pub(crate) struct Files {
    dir: Mutex<Option<PathBuf>>,
    next: AtomicU64,
}

impl Files {
    pub(crate) fn new() -> Self {
        Files {
            dir: Mutex::new(None),
            next: AtomicU64::new(1),
        }
    }

    /// The directory, made on first use with a name no one can guess, so another user cannot
    /// put a file or a link in its place beforehand.
    fn dir(&self) -> io::Result<PathBuf> {
        let mut dir = self.dir.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(d) = &*dir {
            return Ok(d.clone());
        }
        let base = std::env::temp_dir();
        let made = loop {
            let candidate = base.join(format!(
                "dseg-app-{}-{}",
                std::process::id(),
                &crate::guard::random_token()[..12]
            ));
            match make_private_dir(&candidate) {
                Ok(()) => break candidate,
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        };
        *dir = Some(made.clone());
        Ok(made)
    }

    /// Writes `bytes` as `name` and answers the file's path. A later file of the same name
    /// replaces it, which is what flashing a rebuilt image again wants.
    pub(crate) async fn store(&self, name: &str, bytes: &[u8]) -> io::Result<PathBuf> {
        let dir = self.dir()?;
        let name = safe_name(name);
        let n = self.next.fetch_add(1, Ordering::Relaxed);
        let part = dir.join(format!(".{n}.part"));
        let path = dir.join(&name);
        tokio::fs::write(&part, bytes).await?;
        // Renaming is atomic, so a flash job that is reading the previous file of this name
        // never sees half of the new one.
        tokio::fs::rename(&part, &path).await?;
        Ok(path)
    }
}

impl Drop for Files {
    fn drop(&mut self) {
        let dir = self.dir.get_mut().unwrap_or_else(|p| p.into_inner());
        if let Some(dir) = dir.take() {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}

#[cfg(unix)]
fn make_private_dir(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    std::fs::DirBuilder::new().mode(0o700).create(path)
}

#[cfg(not(unix))]
fn make_private_dir(path: &Path) -> io::Result<()> {
    // The temporary directory on Windows is in the user's own profile.
    std::fs::create_dir(path)
}

/// The last component of `name` with only characters that are safe in a file name on every
/// system, so the path the server reports still says which file it is.
pub(crate) fn safe_name(name: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or("");
    let mut out: String = base
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | '+') {
                c
            } else {
                '_'
            }
        })
        .collect();
    while out.starts_with('.') {
        out.remove(0);
    }
    if out.len() > MAX_NAME {
        // Keep the extension, which says what kind of file it is.
        let ext = out
            .rfind('.')
            .map(|i| out[i..].to_owned())
            .filter(|e| e.len() <= 16)
            .unwrap_or_default();
        out.truncate(MAX_NAME - ext.len());
        out.push_str(&ext);
    }
    if out.is_empty() {
        "firmware.elf".to_owned()
    } else {
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_keep_only_their_last_component_and_safe_characters() {
        assert_eq!(safe_name("motor.elf"), "motor.elf");
        assert_eq!(safe_name("C:\\build\\zephyr.elf"), "zephyr.elf");
        assert_eq!(safe_name("../../etc/passwd"), "passwd");
        assert_eq!(safe_name(".hidden"), "hidden");
        assert_eq!(safe_name("my app (v2).elf"), "my_app__v2_.elf");
        assert_eq!(safe_name(""), "firmware.elf");
        assert_eq!(safe_name(".."), "firmware.elf");
        let long = format!("{}.elf", "a".repeat(200));
        let short = safe_name(&long);
        assert_eq!(short.len(), MAX_NAME);
        assert!(short.ends_with(".elf"));
    }

    #[tokio::test]
    async fn files_replace_their_namesake_and_go_away_with_the_store() {
        let files = Files::new();
        let a = files.store("fw.elf", b"one").await.unwrap();
        let b = files.store("fw.elf", b"two").await.unwrap();
        assert_eq!(a, b);
        assert_eq!(std::fs::read(&a).unwrap(), b"two");
        let dir = a.parent().unwrap().to_owned();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o700);
        }
        drop(files);
        assert!(!dir.exists());
    }
}
