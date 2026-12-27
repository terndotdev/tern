//! Settings that name a program or a folder of the computer a backup file came from. What is not
//! on this computer is forgotten, so that tern looks for the program itself and an agent uses its
//! own home folder.

use std::path::Path;

use serde_json::Value;
use tern_server_paths::{
    expand_home, is_network_path, is_on_unknown_share, is_windows_absolute_path,
};

use crate::remap::Style;

/// What an agent's settings name: its program, or the program of a local ACP agent.
const PROGRAMS: [&str; 2] = ["binaryPath", "commandPath"];
/// Where they say it keeps its sign-in and settings.
const HOMES: [&str; 2] = ["homePath", "shadowHomePath"];

/// This computer, as a setting names places on it.
pub struct Here<'a> {
    pub home: &'a Path,
    pub style: Style,
}

impl Here<'_> {
    /// Whether what `path` names is here. A network share counts only when the home folder is on
    /// it: Windows would sign in to whatever computer a file made by someone else names.
    pub fn has(&self, path: &str) -> bool {
        let path = self.expanded(path);
        !self.is_on_share(&path) && Path::new(&path).exists()
    }

    /// Whether this computer could have a folder at `path`: it is written as this OS writes one.
    fn could_have(&self, path: &str) -> bool {
        !is_foreign(path, self.style) && !self.is_on_share(&self.expanded(path))
    }

    fn expanded(&self, path: &str) -> String {
        expand_home(path, &self.home.to_string_lossy())
    }

    fn is_on_share(&self, path: &str) -> bool {
        is_on_unknown_share(path, &[self.home.to_string_lossy().into_owned()])
    }

    /// Forgets in the server's `settings` the programs and home folders of agents that are not
    /// here, and a folder for worktrees that only another OS can have.
    pub fn forget_missing(&self, settings: &mut Value) {
        let Some(settings) = settings.as_object_mut() else {
            return;
        };
        // One this OS could have is made with the first worktree.
        let worktrees = settings.get("worktreesDirectory").and_then(Value::as_str);
        if worktrees.is_some_and(|folder| is_foreign(folder.trim(), self.style)) {
            settings.shift_remove("worktreesDirectory");
        }
        let instances = settings.get_mut("providerInstances");
        let Some(instances) = instances.and_then(Value::as_object_mut) else {
            return;
        };
        let driver = |instance: &Value| instance.get("driver").cloned();
        let drivers: Vec<_> = instances.values().map(driver).collect();
        for (id, instance) in instances {
            let own = driver(instance);
            // Without its home folder, another instance would use the account of the first.
            let is_only = own.as_ref().and_then(Value::as_str) == Some(id)
                && drivers.iter().filter(|driver| **driver == own).count() == 1;
            let Some(config) = instance.get_mut("config").and_then(Value::as_object_mut) else {
                continue;
            };
            config.retain(|name, value| {
                let path = value.as_str().map(str::trim).filter(|value| is_path(value));
                let Some(path) = path else {
                    return true;
                };
                if PROGRAMS.contains(&name.as_str()) {
                    self.has(path)
                } else if HOMES.contains(&name.as_str()) {
                    self.has(path) || !is_only && self.could_have(path)
                } else {
                    true
                }
            });
        }
    }
}

/// Whether a setting names a place rather than a program to look for in `PATH`.
fn is_path(value: &str) -> bool {
    value == "~" || value.contains(['/', '\\']) || is_windows_absolute_path(value)
}

/// Whether `path` is written as another OS than the one of `here` writes it: `/opt/a` on Windows,
/// where it is on no drive, and `C:\a`, `\\computer\a` and `~\a` elsewhere, where `\` is a letter.
fn is_foreign(path: &str, here: Style) -> bool {
    match here {
        Style::Windows => path.starts_with('/') && !is_network_path(path),
        Style::Posix => is_windows_absolute_path(path) || path.starts_with(r"~\"),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_path_of_another_os_is_known_by_how_it_is_written() {
        let posix = ["/opt/homebrew/bin/claude", "/home/al/.codex", "/"];
        let windows = [
            r"C:\Users\al\AppData\Roaming\npm\claude.cmd",
            "c:/tools/codex.exe",
            r"\\server\share\claude.exe",
        ];
        for path in posix {
            assert!(is_foreign(path, Style::Windows), "{path}");
            assert!(!is_foreign(path, Style::Posix), "{path}");
        }
        for path in windows {
            assert!(is_foreign(path, Style::Posix), "{path}");
            assert!(!is_foreign(path, Style::Windows), "{path}");
        }
        assert!(is_foreign(r"~\bin\claude.exe", Style::Posix));
        for either in ["~/bin/claude", "claude", ""] {
            assert!(!is_foreign(either, Style::Windows) && !is_foreign(either, Style::Posix));
        }
        for path in posix.into_iter().chain(windows).chain(["~", "~/a", "a/b"]) {
            assert!(is_path(path), "{path}");
        }
        for name in ["claude", "claude.cmd", ""] {
            assert!(!is_path(name), "{name}");
        }
    }

    /// The config each of `instances` keeps on a computer whose home has `bin/claude` and
    /// `.codex-work`.
    fn kept(instances: Value) -> Value {
        let home = tempfile::tempdir().unwrap();
        for folder in ["bin", ".codex-work"] {
            std::fs::create_dir(home.path().join(folder)).unwrap();
        }
        std::fs::write(home.path().join("bin/claude"), "").unwrap();
        let mut settings = json!({ "providerInstances": instances });
        let here = Here {
            home: home.path(),
            style: Style::HERE,
        };
        here.forget_missing(&mut settings);
        settings["providerInstances"].take()
    }

    /// Paths another computer had, of every OS, that are not here.
    const MISSING: [&str; 6] = [
        "/opt/homebrew/bin/no-such-program",
        "/usr/local/bin/no-such-program",
        r"C:\Users\al\AppData\Roaming\npm\no-such-program.cmd",
        "D:/tools/no-such-program.exe",
        r"\\server\share\no-such-program.exe",
        "~/bin/no-such-program",
    ];

    #[test]
    fn programs_that_are_not_here_are_forgotten_whatever_os_they_come_from() {
        for missing in MISSING {
            let found = kept(json!({
                "claudeAgent": { "driver": "claudeAgent", "config": {
                    "binaryPath": missing, "launchArgs": "--verbose",
                } },
                "agent": { "driver": "acpRegistry", "config": {
                    "source": "local", "commandPath": format!(" {missing} "),
                    "commandArgs": ["--config", missing],
                } },
            }));
            assert_eq!(
                found["claudeAgent"]["config"],
                json!({ "launchArgs": "--verbose" })
            );
            assert_eq!(
                found["agent"]["config"],
                json!({ "source": "local", "commandArgs": ["--config", missing] })
            );
        }
        // One that is here stays, and so does a name to look for.
        for present in ["~/bin/claude", "claude", " claude ", ""] {
            let instances = json!({
                "claudeAgent": { "driver": "claudeAgent", "config": { "binaryPath": present } },
            });
            assert_eq!(kept(instances.clone()), instances, "{present}");
        }
    }

    #[test]
    fn an_agent_uses_its_own_home_when_the_one_it_had_is_not_here() {
        let codex = |home: &str| {
            json!({ "codex": { "driver": "codex", "config": {
                "homePath": home, "shadowHomePath": home, "setupMode": "existing",
            } } })
        };
        for missing in MISSING {
            let found = kept(codex(missing));
            assert_eq!(
                found["codex"]["config"],
                json!({ "setupMode": "existing" }),
                "{missing}"
            );
        }
        assert_eq!(kept(codex("~/.codex-work")), codex("~/.codex-work"));
    }

    #[test]
    fn two_accounts_do_not_become_one_since_a_home_is_not_here_yet() {
        let instances = |first: Value, second: Value| {
            json!({
                "codex": { "driver": "codex", "config": first },
                "codex_work": { "driver": "codex", "config": second },
            })
        };
        let foreign = if cfg!(windows) {
            "/srv/work"
        } else {
            r"D:\work"
        };
        let found = kept(instances(json!({}), json!({ "homePath": "~/work" })));
        assert_eq!(
            found["codex_work"]["config"],
            json!({ "homePath": "~/work" })
        );
        // No folder of this computer has such a name.
        let found = kept(instances(json!({}), json!({ "homePath": foreign })));
        assert_eq!(found["codex_work"]["config"], json!({}));
        // An instance the user added is another account than the one tern starts with.
        let alone = json!({ "work": { "driver": "claudeAgent", "config": { "homePath": "~/w" } } });
        assert_eq!(kept(alone.clone()), alone);
    }

    #[test]
    fn worktrees_go_to_terns_own_folder_when_the_one_set_is_another_systems() {
        let home = tempfile::tempdir().unwrap();
        let foreign = if cfg!(windows) {
            "/Volumes/work/trees"
        } else {
            r"D:\trees"
        };
        for (folder, stays) in [(foreign, false), ("~/trees", true), ("", true)] {
            let mut settings = json!({ "worktreesDirectory": folder });
            let here = Here {
                home: home.path(),
                style: Style::HERE,
            };
            here.forget_missing(&mut settings);
            assert_eq!(settings.get("worktreesDirectory").is_some(), stays);
        }
        // Settings that say nothing of it get nothing added.
        let mut settings = json!({ "enableAgentHooks": true });
        Here {
            home: home.path(),
            style: Style::HERE,
        }
        .forget_missing(&mut settings);
        assert_eq!(settings, json!({ "enableAgentHooks": true }));
    }
}
