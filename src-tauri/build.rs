//! Embeds the default launcher configuration.
//!
//! `config/launchers.json` (ignored by git) holds your own SAP servers and is
//! used when present; otherwise the public `config/launchers.example.json`
//! (placeholder servers) is used. Set `SAP_LAUNCHER_PUBLIC=1` to force the
//! example, for example to test what a fresh clone builds.

use std::path::{Path, PathBuf};

fn main() {
    let config = Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("config");
    let private = config.join("launchers.json");
    let example = config.join("launchers.example.json");
    println!("cargo:rerun-if-changed={}", private.display());
    println!("cargo:rerun-if-changed={}", example.display());
    println!("cargo:rerun-if-env-changed=SAP_LAUNCHER_PUBLIC");
    // Printing rerun-if-changed limits rebuilds to the listed paths, so the icon
    // that tauri-build embeds in the exe must be listed too.
    println!("cargo:rerun-if-changed=icons");

    let public = std::env::var("SAP_LAUNCHER_PUBLIC").is_ok_and(|v| v == "1");
    let source = if !public && private.exists() {
        private
    } else {
        println!("cargo:warning=Using config/launchers.example.json (placeholder SAP servers). Put your own in config/launchers.json.");
        example
    };
    let out = PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR")).join("launchers.json");
    std::fs::copy(&source, &out).unwrap_or_else(|e| panic!("could not copy {}: {e}", source.display()));

    tauri_build::build()
}
