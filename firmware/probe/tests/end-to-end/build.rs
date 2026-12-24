//! Builds the firmware for this computer, and links it with its simulated probe.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::{env, thread};

fn main() {
    let here = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let probe = here.join("../..");
    let out = PathBuf::from(env::var("OUT_DIR").unwrap()).join("probe");
    let jobs = thread::available_parallelism().map_or(1, usize::from);

    run(Command::new("cmake")
        .args(["-G", "Ninja", "-DCMAKE_BUILD_TYPE=RelWithDebInfo"])
        // The sanitizers need their own runtime in the program, which Rust's linker does not
        // add. The unit tests have them.
        .arg("-DSANITIZERS=OFF")
        .arg("-S")
        .arg(&probe)
        .arg("-B")
        .arg(&out));
    run(Command::new("cmake").arg("--build").arg(&out).args([
        "--target",
        "probe-bridge",
        "--parallel",
        &jobs.to_string(),
    ]));

    println!("cargo::rustc-link-search=native={}", out.display());
    for library in [
        "probe-bridge",
        "usb-host",
        "simulator",
        "firmware",
        "tinyusb",
    ] {
        println!("cargo::rustc-link-lib=static={library}");
    }
    let runtime = if cfg!(target_os = "macos") {
        "c++"
    } else {
        "stdc++"
    };
    println!("cargo::rustc-link-lib={runtime}");

    for source in ["CMakeLists.txt", "cmake", "src", "tests/simulator"] {
        watch(&probe.join(source));
    }
    watch(&here.join("bridge.cpp"));
}

fn run(command: &mut Command) {
    let status = command
        .status()
        .unwrap_or_else(|e| panic!("cannot start {command:?}: {e}"));
    assert!(status.success(), "{command:?} failed");
}

fn watch(path: &Path) {
    println!("cargo::rerun-if-changed={}", path.display());
}
