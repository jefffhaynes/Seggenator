//! Embeds the built web front end (`app/dist`) into the crate.
//!
//! The front end is built with `npm run build` in `app/`. When `app/dist` does not exist the
//! crate still builds, with no assets, and the server answers with a page that says how to
//! build them. `DSEG_APP_DIST` points at another build output directory.

use std::env;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

fn main() {
    println!("cargo:rerun-if-env-changed=DSEG_APP_DIST");
    let manifest = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("set by cargo"));
    let dist = env::var_os("DSEG_APP_DIST")
        .map(PathBuf::from)
        .unwrap_or_else(|| manifest.join("../../app/dist"));
    // Cargo rescans a directory given here, and reruns this script while the path is
    // missing, so a first front end build is picked up without touching this crate.
    println!("cargo:rerun-if-changed={}", dist.display());

    let mut files = Vec::new();
    if dist.join("index.html").is_file() {
        collect(&dist, &dist, &mut files);
    }
    files.sort();

    let mut out = String::new();
    out.push_str("/// Files of the built front end, by path relative to its root.\n");
    out.push_str("pub(crate) static ASSETS: &[(&str, &[u8])] = &[\n");
    for (rel, abs) in &files {
        writeln!(out, "    ({rel:?}, include_bytes!({abs:?})),").expect("write to String");
    }
    out.push_str("];\n");

    let out_dir = PathBuf::from(env::var_os("OUT_DIR").expect("set by cargo"));
    let target = out_dir.join("assets.rs");
    if fs::read_to_string(&target).ok().as_deref() != Some(out.as_str()) {
        fs::write(&target, out).expect("write assets.rs");
    }
}

fn collect(root: &Path, dir: &Path, files: &mut Vec<(String, String)>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect(root, &path, files);
        } else if path.is_file() {
            let rel = path
                .strip_prefix(root)
                .expect("inside root")
                .components()
                .map(|c| c.as_os_str().to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join("/");
            if rel.ends_with(".map") {
                continue;
            }
            let abs = fs::canonicalize(&path).unwrap_or(path);
            files.push((rel, abs.to_string_lossy().into_owned()));
        }
    }
}
