//! Builds what runs inside a phone: `su`, `wake`, `dress` and the graphics layer.

use std::env;
use std::path::PathBuf;
use std::process::Command;

/// Complete programs: Android has none of the usual Linux libraries.
const PROGRAM: &[&str] = &["-C", "link-self-contained=yes", "-C", "lto=fat"];
/// A library that needs no other.
const LIBRARY: &[&str] = &[
    "--crate-type=cdylib",
    "-C",
    "target-feature=-crt-static",
    "-C",
    "default-linker-libraries=no",
    "-C",
    "link-arg=--no-undefined",
];

fn main() {
    build("su", "su/main.rs", PROGRAM);
    build("wake", "wake/main.rs", PROGRAM);
    build("dress", "dress/main.rs", PROGRAM);
    build("layer.so", "gles/layer.rs", LIBRARY);
}

fn build(name: &str, source: &str, kind: &[&str]) {
    println!("cargo:rerun-if-changed={}", source.split('/').next().unwrap());
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join(name);
    let status = Command::new(env::var_os("RUSTC").unwrap())
        .args(["--edition", "2024", "--target", "x86_64-unknown-linux-musl", source, "-o"])
        .arg(&out)
        .args(["-C", "opt-level=z", "-C", "codegen-units=1"])
        .args(["-C", "panic=abort", "-C", "strip=symbols"])
        .args(["-C", "linker=rust-lld", "-C", "linker-flavor=ld.lld"])
        .args(kind)
        .status();
    assert!(
        status.is_ok_and(|status| status.success()),
        "cannot build {name} for Android; try: rustup target add x86_64-unknown-linux-musl"
    );
}
