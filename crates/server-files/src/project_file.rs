//! `tern.json`, the file a project keeps its own settings for tern in, and `t3.json`, the name
//! projects set up before #910 use, which is read when there is no `tern.json`.

use std::io::Read;
use std::path::Path;

/// The file's names, today's first.
pub const NAMES: [&str; 2] = ["tern.json", "t3.json"];

/// More than any project file holds.
const MAX_BYTES: u64 = 1024 * 1024;

/// The text of the project file in `root`, or `None` when it has none that can be read.
pub fn read(root: &Path) -> Option<String> {
    let file = NAMES
        .iter()
        .find_map(|name| std::fs::File::open(root.join(name)).ok())?;
    let mut text = String::new();
    file.take(MAX_BYTES).read_to_string(&mut text).ok()?;
    Some(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_former_name_only_without_todays() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(read(dir.path()), None);
        std::fs::write(dir.path().join("t3.json"), "former").unwrap();
        assert_eq!(read(dir.path()).as_deref(), Some("former"));
        std::fs::write(dir.path().join("tern.json"), "today").unwrap();
        assert_eq!(read(dir.path()).as_deref(), Some("today"));
    }
}
