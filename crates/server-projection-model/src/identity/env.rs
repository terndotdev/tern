//! The environment the identity resolver gives git, built from the one the
//! server inherited, which `tern-server-projection`'s `identity` reads.

use std::ffi::{OsStr, OsString};

use regex::Regex;

/// Repository selectors `unsetInheritedRepositoryEnv` (`apps/server/src/vcs/VcsProcess.ts`) unsets.
pub const REPOSITORY_SELECTORS: &[&str] = &[
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_COMMON_DIR",
    "GIT_INDEX_FILE",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
];

/// The resolver's `gitEnv`: the inherited environment without repository
/// selectors, plus `safe.bareRepository=explicit` through `gitConfigEnv`.
/// Unlike `VcsProcess`, it sets no `LANGUAGE` and none of the server's other
/// config.
pub fn git_env(inherited: &[(OsString, OsString)]) -> Vec<(OsString, OsString)> {
    let mut env: Vec<(OsString, OsString)> = inherited
        .iter()
        .filter(|(name, _)| !REPOSITORY_SELECTORS.iter().any(|selector| name == selector))
        .cloned()
        .collect();
    for (key, value) in git_config_env(inherited, "safe.bareRepository", "explicit") {
        env.retain(|(name, _)| name.as_os_str() != OsStr::new(&key));
        env.push((key.into(), value.into()));
    }
    env
}

/// `gitConfigEnv` (`apps/server/src/vcs/VcsProcess.ts`) on macOS: appends a
/// setting after the inherited `GIT_CONFIG_COUNT` ones, and adds nothing
/// when the inherited count is one git would refuse.
fn git_config_env(
    inherited: &[(OsString, OsString)],
    key: &str,
    value: &str,
) -> Vec<(String, String)> {
    let count = inherited
        .iter()
        .rev()
        .find(|(name, _)| name == "GIT_CONFIG_COUNT")
        .map(|(_, count)| count.to_string_lossy().into_owned());
    let count = match count.as_deref() {
        None | Some("") => 0,
        Some(text) => {
            static COUNT: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
                #[expect(
                    clippy::expect_used,
                    reason = "The Git count pattern is a fixed ASCII literal"
                )]
                Regex::new(r"^[ \t\r\n\x0B\x0C]*(?:\+?[0-9]+|-0+)").expect("valid pattern")
            });
            if COUNT.find(text).map(|found| found.as_str()) != Some(text) {
                return Vec::new();
            }
            // `Number.parseInt`: "-0" counts as 0. A count past u64 would
            // lose precision in JavaScript; git refuses such a count anyway.
            let digits = text.trim_start_matches([' ', '\t', '\r', '\n', '\u{b}', '\u{c}']);
            if digits.starts_with('-') {
                0
            } else {
                match digits.trim_start_matches('+').parse::<u64>() {
                    Ok(count) => count,
                    Err(_) => return Vec::new(),
                }
            }
        }
    };
    let Some(next) = count.checked_add(1) else {
        return Vec::new();
    };
    vec![
        ("GIT_CONFIG_COUNT".to_owned(), next.to_string()),
        (format!("GIT_CONFIG_KEY_{count}"), key.to_owned()),
        (format!("GIT_CONFIG_VALUE_{count}"), value.to_owned()),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(pairs: &[(&str, &str)]) -> Vec<(OsString, OsString)> {
        pairs
            .iter()
            .map(|(k, v)| ((*k).into(), (*v).into()))
            .collect()
    }

    fn get<'a>(env: &'a [(OsString, OsString)], key: &str) -> Option<&'a str> {
        env.iter()
            .find(|(name, _)| name == key)
            .and_then(|(_, value)| value.to_str())
    }

    #[test]
    fn git_runs_without_inherited_selectors_and_with_explicit_bare_repositories() {
        let out = git_env(&env(&[
            ("GIT_DIR", "/hook"),
            ("HOME", "/h"),
            ("LANGUAGE", "ko"),
        ]));
        assert_eq!(get(&out, "GIT_DIR"), None);
        assert_eq!(get(&out, "HOME"), Some("/h"));
        assert_eq!(get(&out, "LANGUAGE"), Some("ko"));
        assert_eq!(get(&out, "GIT_CONFIG_COUNT"), Some("1"));
        assert_eq!(get(&out, "GIT_CONFIG_KEY_0"), Some("safe.bareRepository"));
        assert_eq!(get(&out, "GIT_CONFIG_VALUE_0"), Some("explicit"));
    }

    #[test]
    fn the_setting_goes_after_inherited_ones() {
        let out = git_env(&env(&[("GIT_CONFIG_COUNT", " +2")]));
        assert_eq!(get(&out, "GIT_CONFIG_COUNT"), Some("3"));
        assert_eq!(get(&out, "GIT_CONFIG_KEY_2"), Some("safe.bareRepository"));
        let out = git_env(&env(&[("GIT_CONFIG_COUNT", "-00")]));
        assert_eq!(get(&out, "GIT_CONFIG_COUNT"), Some("1"));
        assert_eq!(get(&out, "GIT_CONFIG_KEY_0"), Some("safe.bareRepository"));
        // A count git refuses is left for git to report.
        let out = git_env(&env(&[("GIT_CONFIG_COUNT", "2x")]));
        assert_eq!(get(&out, "GIT_CONFIG_COUNT"), Some("2x"));
        assert_eq!(get(&out, "GIT_CONFIG_KEY_2"), None);
    }
}
