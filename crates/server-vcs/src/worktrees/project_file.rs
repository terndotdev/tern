//! The two fields of `t3.json` (`T3ProjectFile`) a new worktree reads: its sparse-checkout
//! pattern file and how its submodules are initialized. A file that is not a JSON object, or
//! whose fields have the wrong type, is invalid as a whole, as upstream's decoding fails it.

use serde_json::Value;

/// `T3_PROJECT_FILE_NAME`.
pub(super) const NAME: &str = "t3.json";

/// `T3_PROJECT_FILE_PATH_MAX_LENGTH`.
const PATH_MAX_LENGTH: usize = 1024;

#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct ProjectFile {
    /// `worktreeSparsePatternsPath`.
    pub sparse_patterns_path: Option<String>,
    /// `worktreeSubmodules`: `recursive`, `top-level` or `none`.
    pub submodules: Option<String>,
}

/// `parseT3ProjectFile` for the fields a worktree reads.
pub(super) fn parse(contents: &str) -> Option<ProjectFile> {
    let Value::Object(file) = serde_json::from_str::<Value>(contents).ok()? else {
        return None;
    };
    let mut parsed = ProjectFile::default();
    if let Some(path) = file.get("worktreeSparsePatternsPath") {
        let path = path.as_str()?.trim();
        if path.is_empty() || path.encode_utf16().count() > PATH_MAX_LENGTH {
            return None;
        }
        parsed.sparse_patterns_path = Some(path.to_owned());
    }
    if let Some(mode) = file.get("worktreeSubmodules") {
        let mode = mode.as_str()?;
        if !matches!(mode, "recursive" | "top-level" | "none") {
            return None;
        }
        parsed.submodules = Some(mode.to_owned());
    }
    Some(parsed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_worktree_reads_only_valid_fields() {
        assert_eq!(
            parse(
                r#"{ "worktreeSparsePatternsPath": " .t3/sparse ", "worktreeSubmodules": "none" }"#
            ),
            Some(ProjectFile {
                sparse_patterns_path: Some(".t3/sparse".into()),
                submodules: Some("none".into()),
            })
        );
        assert_eq!(parse("{}"), Some(ProjectFile::default()));
        assert_eq!(parse(r#"{ "worktreeSubmodules": "all" }"#), None);
        assert_eq!(parse(r#"{ "worktreeSparsePatternsPath": "" }"#), None);
        assert_eq!(parse("[]"), None);
    }
}
