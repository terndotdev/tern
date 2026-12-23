//! Builds the program that runs a stand-in's script on Windows (`src/launcher.rs`).

use std::path::PathBuf;
use std::process::Command;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=src/launcher.rs");
    let variable = |name: &str| std::env::var(name).map_err(|error| format!("{name}: {error}"));
    if variable("CARGO_CFG_TARGET_OS")? != "windows" {
        return Ok(());
    }
    let launcher = PathBuf::from(variable("OUT_DIR")?).join("launcher.exe");
    if !variable("HOST")?.contains("windows") {
        // Another OS only checks the code for Windows, and has no linker for it.
        std::fs::write(launcher, [])?;
        return Ok(());
    }
    let status = Command::new(variable("RUSTC")?)
        .args(["--edition", "2024", "-O", "--target", &variable("TARGET")?])
        .arg("-o")
        .arg(launcher)
        .arg("src/launcher.rs")
        .status()?;
    if !status.success() {
        return Err(format!("the launcher of the stand-ins did not build: {status}").into());
    }
    Ok(())
}
