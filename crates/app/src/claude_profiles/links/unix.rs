use std::fs::DirBuilder;
use std::io;
use std::os::unix::fs::DirBuilderExt as _;
use std::path::Path;

/// A folder only the user can enter: mode 0700.
pub fn private_dir() -> DirBuilder {
    let mut builder = DirBuilder::new();
    builder.mode(0o700);
    builder
}

/// The links of one account folder.
pub struct Links;

impl Links {
    pub fn of(_folder: &Path) -> io::Result<Self> {
        Ok(Self)
    }

    /// Makes `link`, the entry `name` of the folder, lead to `source`.
    pub fn make(&mut self, _name: &str, source: &Path, link: &Path) -> io::Result<()> {
        std::os::unix::fs::symlink(source, link)
    }

    /// A symlink stays one whatever is written on either side.
    pub fn mend(&self, _name: &str, _source: &Path, _link: &Path) -> io::Result<()> {
        Ok(())
    }
}
