//! The shell a server's terminals open, and how a command tern types there is
//! written for it.

use tern_protocol::server::EnvironmentDescriptor;

/// The shell of a server's terminals. The terminal runs on the server, so its
/// system decides, not this computer's.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Shell {
    /// The user's own on macOS and Linux.
    #[default]
    Posix,
    /// PowerShell, on Windows.
    PowerShell,
}

impl Shell {
    /// The shell on the server `environment` describes. A server that does
    /// not say has a POSIX one, as upstream takes every system but Windows.
    pub fn of(environment: Option<&EnvironmentDescriptor>) -> Self {
        let windows = environment
            .and_then(|environment| environment.platform.as_ref())
            .is_some_and(|platform| platform.os == "windows");
        if windows {
            Self::PowerShell
        } else {
            Self::Posix
        }
    }

    /// `text` as one word, whatever it holds.
    fn quoted(self, text: &str) -> String {
        match self {
            Self::Posix => format!("'{}'", text.replace('\'', r"'\''")),
            Self::PowerShell => format!("'{}'", text.replace('\'', "''")),
        }
    }

    /// The start of a command that runs the program at `path`.
    pub fn run(self, path: &str) -> String {
        let plain: &[u8] = match self {
            Self::Posix => b"/._-~+",
            Self::PowerShell => br"\:/._-~+",
        };
        if path
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || plain.contains(&byte))
        {
            return path.to_owned();
        }
        match self {
            Self::Posix => self.quoted(path),
            // A quoted word alone is a text that PowerShell prints.
            Self::PowerShell => format!("& {}", self.quoted(path)),
        }
    }

    /// `command` with `name` set to `value` for it. PowerShell keeps it for
    /// the rest of the terminal, which tern opens for this one command.
    pub fn with_variable(self, name: &str, value: &str, command: &str) -> String {
        let value = self.quoted(value);
        match self {
            Self::Posix => format!("{name}={value} {command}"),
            Self::PowerShell => format!("$env:{name}={value}; {command}"),
        }
    }

    /// `command`, after which the shell ends if it succeeded. One that failed
    /// leaves the terminal open with what it said.
    pub fn then_exit(self, command: &str) -> String {
        match self {
            Self::Posix => format!("{command} && exit"),
            Self::PowerShell => format!("{command}; if ($LASTEXITCODE -eq 0) {{ exit }}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_servers_system_decides_the_shell() {
        let environment = |platform: serde_json::Value| -> EnvironmentDescriptor {
            serde_json::from_value(serde_json::json!({
                "environmentId": "e",
                "platform": platform,
            }))
            .unwrap()
        };
        let shell = |os: &str| Shell::of(Some(&environment(serde_json::json!({"os": os}))));
        assert_eq!(shell("windows"), Shell::PowerShell);
        assert_eq!(shell("darwin"), Shell::Posix);
        assert_eq!(
            Shell::of(Some(&environment(serde_json::Value::Null))),
            Shell::Posix
        );
        assert_eq!(Shell::of(None), Shell::Posix);
    }

    #[test]
    fn a_program_is_quoted_only_where_its_path_needs_it() {
        assert_eq!(
            Shell::Posix.run("/opt/my tools/claude"),
            "'/opt/my tools/claude'"
        );
        assert_eq!(Shell::Posix.run("~/bin/claude"), "~/bin/claude");
        for (path, run) in [
            ("claude", "claude"),
            (r"C:\npm\claude.cmd", r"C:\npm\claude.cmd"),
            (r"C:\it's here\claude.exe", r"& 'C:\it''s here\claude.exe'"),
        ] {
            assert_eq!(Shell::PowerShell.run(path), run);
        }
    }
}
