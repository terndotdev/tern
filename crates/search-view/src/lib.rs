//! Search's views: the command palette and the file picker (`palette`), and
//! the Search tab beside the conversation (`search_panel`).

#![warn(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

pub mod palette;
pub mod search_panel;
pub mod text;

gpui_kit::actions!(
    tern,
    [
        /// Opens the command palette, or closes it.
        ToggleCommandPalette,
        /// Opens the picker of the files of the thread on screen, or closes it.
        ToggleFilePicker,
        /// Shows the file highlighted in the file picker in Finder.
        RevealPickedFile,
    ]
);
