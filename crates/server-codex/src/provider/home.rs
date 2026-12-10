//! Making an instance's shadow home (`materializeCodexShadowHome`), with the checks of
//! [`crate::managed_home`] for existing instances too.

use super::settings::{HomeLayout, Mode};

/// Links the layout's shadow home to its shared one; a direct home needs nothing. The error is
/// what the person reads.
pub async fn materialize(layout: &HomeLayout) -> Result<(), String> {
    let Some(effective) = layout
        .effective
        .clone()
        .filter(|_| layout.mode == Mode::AuthOverlay)
    else {
        return Ok(());
    };
    let shared = layout.shared.clone();
    platform::materialize(shared, effective).await
}

#[cfg(unix)]
mod platform {
    use std::path::PathBuf;

    pub(super) async fn materialize(shared: PathBuf, effective: PathBuf) -> Result<(), String> {
        tokio::task::spawn_blocking(move || {
            crate::managed_home::materialize(&shared, &effective).map_err(|error| error.to_string())
        })
        .await
        .map_err(|_| "Could not prepare the managed Codex home.".to_owned())?
    }
}

#[cfg(not(unix))]
mod platform {
    use std::path::PathBuf;

    pub(super) async fn materialize(_shared: PathBuf, _effective: PathBuf) -> Result<(), String> {
        Err("Codex shadow homes are not available on this platform yet. Clear the instance's shadow home path.".into())
    }
}
