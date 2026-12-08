//! The current and legacy file names for a terminal's history.

use std::path::{Path, PathBuf};

use tern_server_wire::encoding::{base64url_encode, sha256_base64url};

const DEFAULT_TERMINAL: &str = "term-1";
const MAX_FILENAME_BYTES: usize = 143;

/// Names to read in order, beginning with the current destination.
pub fn history_paths(logs: &Path, thread: &str, terminal: &str) -> Vec<PathBuf> {
    let encode = |id: &str| base64url_encode(id.as_bytes());
    let hash = |id: &str| sha256_base64url(id.as_bytes());
    let filename = |thread: &str, terminal: Option<&str>| match terminal {
        Some(terminal) => format!("{thread}_{terminal}.log"),
        None => format!("{thread}.log"),
    };
    let terminal_part = (terminal != DEFAULT_TERMINAL).then(|| encode(terminal));
    let encoded = filename(
        &format!("terminal_{}", encode(thread)),
        terminal_part.as_deref(),
    );
    let current = if encoded.len() <= MAX_FILENAME_BYTES {
        encoded.clone()
    } else {
        let terminal_part = (terminal != DEFAULT_TERMINAL).then(|| hash(terminal));
        filename(
            &format!("terminal_sha256.{}", hash(thread)),
            terminal_part.as_deref(),
        )
    };
    let mut paths = vec![logs.join(current)];
    let old = logs.join(encoded);
    if !paths.contains(&old) {
        paths.push(old);
    }
    if terminal == DEFAULT_TERMINAL
        && let Some(legacy) = legacy_filename(thread)
    {
        paths.push(logs.join(legacy));
    }
    paths
}

fn legacy_filename(thread: &str) -> Option<String> {
    // The old JavaScript expression replaces each UTF-16 code unit separately.
    let legacy: String = thread
        .encode_utf16()
        .map(|unit| match unit {
            0x30..=0x39 | 0x41..=0x5a | 0x61..=0x7a | 0x2d | 0x2e | 0x5f => {
                char::from_u32(u32::from(unit)).unwrap()
            }
            _ => '_',
        })
        .collect();
    (!legacy.to_ascii_lowercase().starts_with("terminal_")).then(|| format!("{legacy}.log"))
}

/// Whether `filename` belongs to any terminal history file of `thread`.
pub fn matches_thread_history_file(thread: &str, filename: &str) -> bool {
    if legacy_filename(thread).as_deref() == Some(filename) {
        return true;
    }
    let encoded = format!("terminal_{}", base64url_encode(thread.as_bytes()));
    let hashed = format!("terminal_sha256.{}", sha256_base64url(thread.as_bytes()));
    [encoded, hashed].into_iter().any(|part| {
        filename == format!("{part}.log")
            || filename
                .strip_prefix(&part)
                .is_some_and(|rest| rest.starts_with('_'))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encoded_and_legacy_names_do_not_escape_the_log_directory() {
        let paths = history_paths(Path::new("logs"), "../😀", "term-1");
        assert_eq!(paths[0], Path::new("logs/terminal_Li4v8J-YgA.log"));
        assert_eq!(paths[1], Path::new("logs/..___.log"));
        assert_eq!(
            history_paths(Path::new("logs"), "TERMINAL_name", "term-1").len(),
            1
        );
    }

    #[test]
    fn long_names_use_a_bounded_hash_and_keep_the_old_name_for_migration() {
        let paths = history_paths(Path::new("logs"), &"t".repeat(400), "setup");
        assert_eq!(paths.len(), 2);
        assert!(paths[0].file_name().unwrap().len() <= MAX_FILENAME_BYTES);
        assert!(paths[1].file_name().unwrap().len() > MAX_FILENAME_BYTES);
    }
}
