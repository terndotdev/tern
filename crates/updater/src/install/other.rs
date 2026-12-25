//! Fallback for installations without a native update adapter.

use std::path::{Path, PathBuf};

use super::{InstallError, Unavailable};
use crate::{Asset, Release, Version};

pub fn availability(_executable: &Path) -> Result<PathBuf, Unavailable> {
    Err(Unavailable::Platform)
}

pub fn asset(_bundle: &Path) -> Result<Asset, Unavailable> {
    Err(Unavailable::Platform)
}

pub fn install(_archive: &Path, _release: &Release, _bundle: &Path) -> Result<(), InstallError> {
    Err(InstallError::Unavailable)
}

pub fn outcome(_bundle: &Path) -> Option<Result<Version, InstallError>> {
    None
}
