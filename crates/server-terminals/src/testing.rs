//! The home the tests start shells in.

use std::path::Path;

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub(crate) use windows::with_console_interrupts;

/// What names the user's folders, for shells whose startup files and history are to be in the
/// scratch `home` and not the developer's.
pub(crate) fn scratch_home(home: &Path) -> Vec<(String, Option<String>)> {
    std::fs::create_dir_all(home).unwrap();
    let app_data = home.join("AppData");
    let folders = [
        ("HOME", home.to_owned()),
        ("USERPROFILE", home.to_owned()),
        ("APPDATA", app_data.join("Roaming")),
        ("LOCALAPPDATA", app_data.join("Local")),
    ]
    .map(|(name, folder)| (name.to_owned(), Some(folder.to_string_lossy().into_owned())));
    let unset = ["XDG_CONFIG_HOME", "ZDOTDIR"].map(|name| (name.to_owned(), None));
    folders.into_iter().chain(unset).collect()
}
