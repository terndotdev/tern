use std::{env, fs, path::PathBuf};

#[path = "src/sdk/pin_metadata.rs"]
mod pin_metadata;

fn main() -> Result<(), String> {
    const LOCKFILE: &str = "../../bridge/package-lock.json";
    println!("cargo:rerun-if-changed={LOCKFILE}");
    println!("cargo:rerun-if-changed=src/sdk/pin_metadata.rs");

    let lockfile = fs::read_to_string(LOCKFILE)
        .map_err(|error| format!("bridge/package-lock.json: {error}"))?;
    let (version, sha512) = pin_metadata::parse(&lockfile)
        .map_err(|error| format!("bridge/package-lock.json: {error}"))?;
    let output = env::var_os("OUT_DIR").ok_or("Cargo did not set OUT_DIR")?;
    fs::write(
        PathBuf::from(output).join("sdk-pin.rs"),
        format!("({version:?}, &{sha512:?})"),
    )
    .map_err(|error| format!("could not write the Claude SDK pin: {error}"))
}
