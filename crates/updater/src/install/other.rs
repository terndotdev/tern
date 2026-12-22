//! Only the macOS app updates itself. Linux packages update through the
//! package manager, so here the updater says it is not available.

use std::path::{Path, PathBuf};

use super::{InstallError, Unavailable};
use crate::release::Release;

pub fn availability(_executable: &Path) -> Result<PathBuf, Unavailable> {
    Err(Unavailable::Platform)
}

pub fn install(
    _archive: &Path,
    _release: &Release,
    _bundle: &Path,
) -> Result<PathBuf, InstallError> {
    Err(InstallError::Unavailable)
}

pub fn relaunch(_bundle: &Path, _leftover: &Path) -> Result<(), InstallError> {
    Err(InstallError::Unavailable)
}
