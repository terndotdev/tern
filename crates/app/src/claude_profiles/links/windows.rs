use std::fs::DirBuilder;
use std::io;
use std::os::windows::fs::symlink_file;
use std::path::Path;

use windows_sys::Win32::Foundation::ERROR_PRIVILEGE_NOT_HELD;

use super::junction;
use super::second_names::{SecondNames, one_file, rejoin};

/// A folder takes its parent's access list, which in the user's profile lets
/// in only the user, SYSTEM and administrators.
pub fn private_dir() -> DirBuilder {
    DirBuilder::new()
}

/// The links of one account folder: a junction for a folder, and for a file a
/// symlink where the user may make one, else a second name for the file.
pub struct Links {
    second_names: SecondNames,
}

impl Links {
    pub fn of(folder: &Path) -> io::Result<Self> {
        Ok(Self {
            second_names: SecondNames::read(folder)?,
        })
    }

    /// Makes `link`, the entry `name` of the folder, lead to `source`.
    pub fn make(&mut self, name: &str, source: &Path, link: &Path) -> io::Result<()> {
        if source.is_dir() {
            return junction::make(source, link);
        }
        match symlink_file(source, link) {
            Err(error) if error.raw_os_error() == Some(ERROR_PRIVILEGE_NOT_HELD.cast_signed()) => {
                self.second_names.add(name)?;
                one_file(source, link).map_err(|error| {
                    if error.kind() == io::ErrorKind::CrossesDevices {
                        io::Error::new(
                            error.kind(),
                            format!(
                                "Windows links {} from another drive only in Developer Mode. Turn it on in Windows Settings, then try again.",
                                source.display()
                            ),
                        )
                    } else {
                        error
                    }
                })
            }
            made => made,
        }
    }

    /// Makes `link` and `source` one file again where a program replaced one
    /// of them instead of writing into it.
    pub fn mend(&self, name: &str, source: &Path, link: &Path) -> io::Result<()> {
        if self.second_names.holds(name) {
            rejoin(link, source)
        } else {
            Ok(())
        }
    }
}
