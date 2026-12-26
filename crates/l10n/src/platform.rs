//! The desktop systems tern runs on, and picking text by them. `docs/l10n.md`
//! ("Systems") says when text names a system.

/// A desktop system tern runs on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Platform {
    Mac,
    Windows,
    Linux,
}

impl Platform {
    /// The system this tern was built for. A Unix that is not macOS reads as
    /// Linux.
    pub const HERE: Self = if cfg!(target_os = "macos") {
        Self::Mac
    } else if cfg!(windows) {
        Self::Windows
    } else {
        Self::Linux
    };

    /// The text for this system.
    pub const fn pick(
        self,
        macos: &'static str,
        windows: &'static str,
        linux: &'static str,
    ) -> &'static str {
        match self {
            Self::Mac => macos,
            Self::Windows => windows,
            Self::Linux => linux,
        }
    }
}

/// The text for the system tern runs on, where all three differ, as the name
/// of the file manager does.
pub const fn by_platform(
    macos: &'static str,
    windows: &'static str,
    linux: &'static str,
) -> &'static str {
    Platform::HERE.pick(macos, windows, linux)
}

/// `macos` on a Mac and `other` on Windows and Linux, as what the computer is
/// called: "this Mac" and "this computer".
pub const fn mac_or(macos: &'static str, other: &'static str) -> &'static str {
    Platform::HERE.pick(macos, other, other)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_system_gets_its_own_text() {
        for (platform, text) in [
            (Platform::Mac, "Finder"),
            (Platform::Windows, "File Explorer"),
            (Platform::Linux, "File Manager"),
        ] {
            assert_eq!(
                platform.pick("Finder", "File Explorer", "File Manager"),
                text
            );
        }
    }

    #[test]
    fn tern_reads_as_the_system_it_was_built_for() {
        let (file_manager, computer) = if cfg!(target_os = "macos") {
            ("Finder", "this Mac")
        } else if cfg!(windows) {
            ("File Explorer", "this computer")
        } else {
            ("File Manager", "this computer")
        };
        assert_eq!(
            by_platform("Finder", "File Explorer", "File Manager"),
            file_manager
        );
        assert_eq!(mac_or("this Mac", "this computer"), computer);
    }
}
