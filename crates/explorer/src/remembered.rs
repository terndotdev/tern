//! The folders each tree had open, so a folder's tree opens them again the
//! next time it shows, as upstream keeps them (`readExpandedDirectories`
//! and `writeExpandedDirectories` in
//! `upstream/apps/web/src/components/files/fileTreeExpansion.ts`).

/// Folders are kept most recent first and capped, so worktrees that come
/// and go do not grow the list.
pub const MAX_ROOTS: usize = 20;

/// Every folder kept is listed when its tree opens, so a tree keeps the
/// folders nearest its root.
pub const MAX_PATHS_PER_ROOT: usize = 100;

/// The open folders of each tree, by its root, most recent first.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Remembered {
    roots: Vec<(String, Vec<String>)>,
}

impl Remembered {
    /// The folders the tree at `root` had open, nearest the root first.
    pub fn read(&self, root: &str) -> Vec<String> {
        self.roots
            .iter()
            .find(|(kept, _)| kept == root)
            .map(|(_, paths)| nearest_to_root(paths.clone()))
            .unwrap_or_default()
    }

    /// Keeps `paths` as the folders open at `root`, which becomes the most
    /// recent. A tree with none open is forgotten.
    pub fn write(&mut self, root: &str, paths: Vec<String>) {
        self.roots.retain(|(kept, _)| kept != root);
        if !paths.is_empty() {
            self.roots
                .insert(0, (root.to_owned(), nearest_to_root(paths)));
        }
        self.roots.truncate(MAX_ROOTS);
    }
}

impl Remembered {
    /// The roots `value` lists, most recent first, as [`Self::write_json`]
    /// writes them. Entries tern cannot read are left out.
    pub fn read_json(value: Option<&serde_json::Value>) -> Self {
        let mut remembered = Self::default();
        let entries = value.and_then(serde_json::Value::as_array);
        // Written oldest first, so the most recent ends up first again.
        for entry in entries.into_iter().flatten().rev() {
            let Some(root) = entry.get("root").and_then(serde_json::Value::as_str) else {
                continue;
            };
            let paths = entry
                .get("paths")
                .and_then(serde_json::Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(serde_json::Value::as_str)
                .map(str::to_owned)
                .collect();
            remembered.write(root, paths);
        }
        remembered
    }

    /// Each root with its open folders, most recent first.
    pub fn write_json(&self) -> serde_json::Value {
        self.roots
            .iter()
            .map(|(root, paths)| serde_json::json!({ "root": root, "paths": paths }))
            .collect()
    }
}

fn nearest_to_root(mut paths: Vec<String>) -> Vec<String> {
    if paths.len() > MAX_PATHS_PER_ROOT {
        paths.sort_by_key(|path| path.split('/').count());
        paths.truncate(MAX_PATHS_PER_ROOT);
    }
    paths
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_each_root_apart_and_forgets_an_empty_one() {
        let mut remembered = Remembered::default();
        remembered.write("/a", vec!["src".into()]);
        remembered.write("/b", vec!["docs".into()]);
        assert_eq!(remembered.read("/a"), ["src"]);
        assert_eq!(remembered.read("/b"), ["docs"]);
        remembered.write("/a", Vec::new());
        assert!(remembered.read("/a").is_empty());
        assert_eq!(remembered.read("/c"), Vec::<String>::new());
    }

    #[test]
    fn keeps_the_most_recent_roots_and_the_folders_nearest_each() {
        let mut remembered = Remembered::default();
        for root in 0..=MAX_ROOTS {
            remembered.write(&format!("/{root}"), vec!["src".into()]);
        }
        // The first root written is the one let go.
        assert!(remembered.read("/0").is_empty());
        assert_eq!(remembered.read(&format!("/{MAX_ROOTS}")), ["src"]);

        let mut deep: Vec<String> = (0..MAX_PATHS_PER_ROOT)
            .map(|at| format!("a/b/{at}"))
            .collect();
        deep.push("top".into());
        remembered.write("/deep", deep);
        let kept = remembered.read("/deep");
        assert_eq!(kept.len(), MAX_PATHS_PER_ROOT);
        assert_eq!(kept[0], "top");
    }
}
