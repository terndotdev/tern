//! Embeds the tern icon in tern.exe. Other targets skip it.

#![warn(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;

use embed_resource::{CompilationResult, ParamsIncludeDirs};

fn main() -> Result<(), String> {
    // Cargo reads these paths from the crate's folder.
    println!("cargo:rerun-if-changed=windows/tern.rc");
    println!("cargo:rerun-if-changed=windows/tern.ico");
    let resources = Path::new(env!("CARGO_MANIFEST_DIR")).join("windows");
    match embed_resource::compile(resources.join("tern.rc"), ParamsIncludeDirs([&resources])) {
        CompilationResult::NotWindows | CompilationResult::Ok => {}
        // The app still builds and runs, with Windows' generic icon.
        CompilationResult::NotAttempted(why) => println!(
            "cargo:warning=tern.exe is built without its icon: no resource compiler ({why}). \
             Install the Windows SDK, or windres for the GNU toolchain."
        ),
        CompilationResult::Failed(why) => {
            return Err(format!(
                "Could not embed the tern icon: {why}. Check windows/tern.rc and windows/tern.ico, then rebuild."
            ));
        }
    }
    Ok(())
}
