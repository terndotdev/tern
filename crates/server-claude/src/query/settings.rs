//! Claude's own settings as the adapter reads them before a query starts: the Claude home, the
//! settings files in Claude Code's precedence, the `--settings` and append-prompt launch
//! arguments, and what those say about compaction, tool search, the subagent cache and the
//! permission modes (`provider/Drivers/ClaudeHome.ts` and the readers in `ClaudeAdapterV2.ts`).
//!
//! Reads that fail are treated as unset, as upstream's are, except where a launch argument the
//! person wrote cannot be read: that stops the turn with a message saying what to fix.

use std::fmt;
use std::io;

use serde_json::{Map, Value};
use tern_server_files::{json, node};

use super::cli_args;
use super::policy::is_bypass_settings;

/// Claude Code's `isEnvTruthy`.
pub fn is_env_truthy(value: Option<&str>) -> bool {
    value.is_some_and(|value| {
        matches!(
            value.trim().to_lowercase().as_str(),
            "1" | "true" | "yes" | "on"
        )
    })
}

/// `path.resolve(base ?? ".", path)`: a relative base resolves against the server's own folder.
fn resolve(base: Option<&str>, path: &str) -> String {
    let process = std::env::current_dir()
        .ok()
        .and_then(|cwd| cwd.to_str().map(str::to_owned))
        .unwrap_or_else(|| "/".to_owned());
    node::resolve(&[&process, base.unwrap_or("."), path]).unwrap_or_else(|| path.to_owned())
}

/// `resolveClaudeHomePath`: the instance's home setting, else an inherited `CLAUDE_CONFIG_DIR`
/// (taken literally, since an environment variable is not shell-expanded), else `~/.claude`.
pub fn home_path(home_setting: &str, config_dir: Option<&str>, home: &str) -> String {
    let setting = home_setting.trim();
    if !setting.is_empty() {
        return resolve(None, &node::expand_home(setting, home));
    }
    match config_dir.map(str::trim).filter(|dir| !dir.is_empty()) {
        Some(inherited) => resolve(None, inherited),
        None => resolve(None, &node::join(&[home, ".claude"])),
    }
}

/// Whether the instance runs Claude on a home other than the host's: the SDK's user settings
/// source is the host's home, so a custom home's own files are read separately.
pub fn is_custom_home(
    home_setting: &str,
    config_dir: Option<&str>,
    host_config_dir: Option<&str>,
) -> bool {
    !home_setting.trim().is_empty() || config_dir != host_config_dir
}

/// `parseGitfileTarget`: where a worktree's `.git` file points.
fn gitfile_target(contents: &str) -> Option<&str> {
    let target = contents
        .strip_prefix("gitdir: ")?
        .trim_end_matches(['\r', '\n']);
    (!target.is_empty()).then_some(target)
}

/// `mainCheckoutRoot`: a worktree's `.git` file points at `<main>/.git/worktrees/<name>`, whose
/// `commondir` leads back to `<main>/.git`. A bare repository has no main checkout, so its
/// worktree keeps its own folder.
fn main_checkout_root(checkout: &str) -> String {
    let root = || -> Option<String> {
        let pointer = std::fs::read_to_string(node::join(&[checkout, ".git"])).ok()?;
        let Some(git_dir) = gitfile_target(&pointer) else {
            return Some(checkout.to_owned());
        };
        let worktree_git_dir = resolve(Some(checkout), git_dir);
        let common_dir =
            std::fs::read_to_string(node::join(&[&worktree_git_dir, "commondir"])).ok()?;
        let common = resolve(Some(&worktree_git_dir), common_dir.trim());
        Some(if node::basename(&common) == ".git" {
            node::dirname(&common)
        } else {
            checkout.to_owned()
        })
    };
    root().unwrap_or_else(|| checkout.to_owned())
}

/// `claudeLocalSettingsDirectory`: Claude Code keeps `.claude/settings.local.json` at the
/// repository's root, or in `cwd` outside a repository or when the root is the home folder.
pub fn local_settings_directory(cwd: &str, home: &str) -> String {
    let mut directory = cwd.to_owned();
    loop {
        if std::fs::exists(node::join(&[&directory, ".git"])).unwrap_or(false) {
            let root = main_checkout_root(&directory);
            return if root == home { cwd.to_owned() } else { root };
        }
        let parent = node::dirname(&directory);
        if parent == directory {
            return cwd.to_owned();
        }
        directory = parent;
    }
}

/// A launch argument the adapter folds out of Claude's own arguments could not be read, so the
/// turn stops rather than run without it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LaunchArgError {
    /// `--append-system-prompt` or `--append-system-prompt-file` with nothing after it.
    AppendMissingValue {
        flag: &'static str,
    },
    AppendFile {
        path: String,
    },
    /// `--settings` is empty, not a JSON object, or names a file that is not one.
    Settings {
        path: Option<String>,
    },
}

impl fmt::Display for LaunchArgError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::AppendMissingValue { flag } => {
                let what = if *flag == "--append-system-prompt" {
                    "text"
                } else {
                    "file path"
                };
                write!(
                    f,
                    "The {flag} launch argument has no {what}. Add it after the flag in the Claude launch arguments, then send the message again."
                )
            }
            Self::AppendFile { path } => write!(
                f,
                "Claude could not read the --append-system-prompt-file launch argument at {path}. Fix the path in the Claude launch arguments, then send the message again."
            ),
            Self::Settings { path } => {
                let at = path
                    .as_deref()
                    .map(|path| format!(" at {path}"))
                    .unwrap_or_default();
                write!(
                    f,
                    "Claude could not read the --settings launch argument{at} as a JSON object. Fix it in the Claude launch arguments, then send the message again."
                )
            }
        }
    }
}

impl std::error::Error for LaunchArgError {}

/// Lenient JSON that must be an object.
fn lenient_object(text: &str) -> Option<Map<String, Value>> {
    match json::parse_lenient(text)? {
        Value::Object(object) => Some(object),
        _ => None,
    }
}

/// The settings files and the instance's environment, read for one Claude instance.
#[derive(Debug, Clone, Copy)]
pub struct SettingsReader<'a> {
    /// The host user's home folder, for `~` and the repository-root check.
    pub home: &'a str,
    /// The Claude home ([`home_path`]).
    pub claude_home: &'a str,
    /// The environment Claude runs with.
    pub environment: &'a Map<String, Value>,
}

impl SettingsReader<'_> {
    fn environment_value(&self, name: &str) -> Option<String> {
        self.environment
            .get(name)
            .and_then(Value::as_str)
            .map(str::to_owned)
    }

    /// `readClaudeAppendSystemPromptFile`: checks the append arguments as the Claude CLI would
    /// and reads the file (a leading `~` expanded) relative to the thread's folder. The query
    /// folds these flags out of Claude's arguments, so a value the CLI would refuse is refused
    /// here, or it would disappear without a word.
    pub fn append_system_prompt_file(
        &self,
        launch_args: &str,
        cwd: Option<&str>,
    ) -> Result<Option<String>, LaunchArgError> {
        let flags = cli_args::parse(launch_args);
        // An explicit `--append-system-prompt ""` is a value the CLI accepts.
        if flags.get("append-system-prompt") == Some(&None) {
            return Err(LaunchArgError::AppendMissingValue {
                flag: "--append-system-prompt",
            });
        }
        let file = match flags.get("append-system-prompt-file") {
            None => return Ok(None),
            Some(Some(file)) if !file.is_empty() => file,
            // `--append-system-prompt-file=` names no file either.
            Some(_) => {
                return Err(LaunchArgError::AppendMissingValue {
                    flag: "--append-system-prompt-file",
                });
            }
        };
        let path = resolve(cwd, &node::expand_home(file, self.home));
        std::fs::read_to_string(&path)
            .map(Some)
            .map_err(|_| LaunchArgError::AppendFile { path })
    }

    /// `readClaudeLaunchArgSettings`: `--settings` starting with a brace is inline JSON, and
    /// anything else a file path that expands a leading `~` and is otherwise relative to the
    /// thread's folder.
    pub fn launch_arg_settings(
        &self,
        launch_args: &str,
        cwd: Option<&str>,
    ) -> Result<Option<Map<String, Value>>, LaunchArgError> {
        let flags = cli_args::parse(launch_args);
        let Some(value) = flags.get("settings") else {
            return Ok(None);
        };
        let trimmed = value.as_deref().unwrap_or("").trim();
        if trimmed.is_empty() {
            return Err(LaunchArgError::Settings { path: None });
        }
        // The CLI also wants a closing brace, but then malformed JSON, secrets included, would
        // become the file path in the message.
        if trimmed.starts_with('{') {
            return lenient_object(trimmed)
                .map(Some)
                .ok_or(LaunchArgError::Settings { path: None });
        }
        let path = resolve(cwd, &node::expand_home(trimmed, self.home));
        std::fs::read_to_string(&path)
            .ok()
            .and_then(|text| lenient_object(&text))
            .map(Some)
            .ok_or(LaunchArgError::Settings { path: Some(path) })
    }

    /// `settingsFilesByPrecedence`: local at the repository's root, then a local file an older
    /// Claude Code left in `cwd`, then the project's, then the Claude home's.
    pub fn files(&self, cwd: Option<&str>) -> Vec<String> {
        let mut files = Vec::new();
        if let Some(cwd) = cwd {
            let local = local_settings_directory(cwd, self.home);
            files.push(node::join(&[&local, ".claude", "settings.local.json"]));
            if local != cwd {
                files.push(node::join(&[cwd, ".claude", "settings.local.json"]));
            }
            files.push(node::join(&[cwd, ".claude", "settings.json"]));
        }
        files.push(node::join(&[self.claude_home, "settings.json"]));
        files
    }

    /// One settings file's `env` value, or `None` when it is unset or the file is unreadable.
    fn file_env(path: &str, name: &str) -> Option<String> {
        let settings = lenient_object(&std::fs::read_to_string(path).ok()?)?;
        match settings.get("env") {
            None => None,
            Some(Value::Object(env)) => env.get(name)?.as_str().map(str::to_owned),
            // upstream's decoder refuses the whole file.
            Some(_) => None,
        }
    }

    /// `resolveClaudeEnv`: a settings `env` beats the process's, `--settings` over local over
    /// project over user.
    pub fn env(
        &self,
        cwd: Option<&str>,
        launch: Option<&Map<String, Value>>,
        name: &str,
    ) -> Option<String> {
        if let Some(value) = launch
            .and_then(|launch| launch.get("env"))
            .and_then(|env| env.get(name))
            .and_then(Value::as_str)
        {
            return Some(value.to_owned());
        }
        self.files(cwd)
            .iter()
            .find_map(|file| Self::file_env(file, name))
            .or_else(|| self.environment_value(name))
    }

    /// Whether to turn Claude Code's tool search on through flag settings
    /// (`resolveToolSearchOverride`).
    pub fn tool_search_override(
        &self,
        cwd: Option<&str>,
        launch: Option<&Map<String, Value>>,
    ) -> bool {
        super::options::tool_search_override(self.env(cwd, launch, "ENABLE_TOOL_SEARCH").as_deref())
    }

    /// A settings file read for compaction: strict JSON, and an object.
    fn compact_settings(path: &str) -> Option<Map<String, Value>> {
        match serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()? {
            Value::Object(settings) => Some(settings),
            _ => None,
        }
    }

    /// `resolveAutoCompactWindow`: the context window Claude compacts against, or `""` when
    /// Claude never compacts or uses its own default. The instance's setting comes first, then
    /// `CLAUDE_CODE_AUTO_COMPACT_WINDOW`, then the model's and the general `autoCompactWindow`
    /// keys, `--settings` first and then the files in precedence.
    pub fn auto_compact_window(
        &self,
        cwd: Option<&str>,
        api_model_id: &str,
        launch: Option<&Map<String, Value>>,
        instance_window: &str,
    ) -> String {
        for name in ["DISABLE_COMPACT", "DISABLE_AUTO_COMPACT"] {
            if is_env_truthy(self.env(cwd, launch, name).as_deref()) {
                return String::new();
            }
        }
        let files = self.files(cwd);
        let enabled = launch
            .and_then(|launch| launch.get("autoCompactEnabled"))
            .and_then(Value::as_bool)
            .or_else(|| {
                files.iter().find_map(|file| {
                    Self::compact_settings(file)?
                        .get("autoCompactEnabled")?
                        .as_bool()
                })
            });
        if enabled == Some(false) {
            return String::new();
        }
        if !instance_window.is_empty() {
            return instance_window.to_owned();
        }
        let valid = |tokens: f64| {
            (tokens.fract() == 0.0 && (100_000.0..=1_000_000.0).contains(&tokens))
                .then(|| (tokens as i64).to_string())
        };
        // Claude ranks the variable above the settings keys.
        if let Some(window) = self
            .env(cwd, launch, "CLAUDE_CODE_AUTO_COMPACT_WINDOW")
            .and_then(|value| valid(tern_server_provider::js::number(&value)))
        {
            return window;
        }
        let model = strip_one_million_suffix(api_model_id);
        let window_from = |settings: &Map<String, Value>| -> Option<String> {
            let model_window = settings
                .get("modelSettings")
                .and_then(|models| models.get(model))
                .and_then(|setting| setting.get("autoCompactWindow"));
            if model_window.and_then(Value::as_str) == Some("auto") {
                return Some(String::new());
            }
            let number = |value: Option<&Value>| value.and_then(Value::as_f64).and_then(valid);
            number(model_window).or_else(|| number(settings.get("autoCompactWindow")))
        };
        if let Some(window) = launch.and_then(window_from) {
            return window;
        }
        files
            .iter()
            .find_map(|file| window_from(&Self::compact_settings(file)?))
            .unwrap_or_default()
    }

    /// `resolveSubagentPromptCacheTtl`: Claude Code's own subagent cache setting in its
    /// precedence, the environment first, then the SDK's resolved settings, then a custom
    /// home's file. `None` leaves Anthropic's default.
    pub fn subagent_prompt_cache_ttl(
        &self,
        resolved: Option<&Value>,
        custom_home: bool,
    ) -> Option<String> {
        let ttl = |value: Option<&str>| {
            value
                .filter(|value| matches!(*value, "5m" | "1h"))
                .map(str::to_owned)
        };
        if let Some(ttl) = ttl(self
            .environment_value("CLAUDE_CODE_SUBAGENT_PROMPT_CACHE_TTL")
            .as_deref())
        {
            return Some(ttl);
        }
        if let Some(value) = resolved
            .and_then(|effective| effective.get("subagentPromptCacheTtl"))
            .and_then(Value::as_str)
        {
            return Some(value.to_owned());
        }
        if !custom_home {
            return None;
        }
        let path = node::join(&[self.claude_home, "settings.json"]);
        let settings = lenient_object(&std::fs::read_to_string(path).ok()?)?;
        match settings.get("subagentPromptCacheTtl") {
            None => None,
            // A value Claude Code would not take makes upstream's decoder refuse the file.
            Some(value) => ttl(value.as_str()),
        }
    }

    /// The Claude home's files `resolveClaudeModeAvailability` reads itself:
    /// `remote-settings.json`, which the SDK does not load in this host, and a custom home's
    /// `settings.json`. A missing file is empty; one that cannot be read, or that does not have
    /// the shape the mode keys take, fails the whole resolution, which then keeps bypass off.
    pub fn mode_files(&self, custom_home: bool) -> Result<ModeFiles, ModeFilesError> {
        let read = |name: &str| -> Result<Value, ModeFilesError> {
            let path = node::join(&[self.claude_home, name]);
            let text = match std::fs::read_to_string(&path) {
                Ok(text) => text,
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    return Ok(Value::Object(Map::new()));
                }
                Err(_) => return Err(ModeFilesError { path }),
            };
            json::parse_lenient(&text)
                .filter(is_bypass_settings)
                .ok_or(ModeFilesError { path })
        };
        Ok(ModeFiles {
            remote: read("remote-settings.json")?,
            home: if custom_home {
                read("settings.json")?
            } else {
                Value::Object(Map::new())
            },
        })
    }
}

/// What [`SettingsReader::mode_files`] reads.
#[derive(Debug, Clone, PartialEq)]
pub struct ModeFiles {
    pub remote: Value,
    pub home: Value,
}

/// A mode settings file that could not be read as settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModeFilesError {
    pub path: String,
}

/// The model id without Claude Code's 1M context suffix, as `modelSettings` keys it.
fn strip_one_million_suffix(model: &str) -> &str {
    let suffix = "[1m]";
    match model.len().checked_sub(suffix.len()) {
        Some(at) if model.is_char_boundary(at) && model[at..].eq_ignore_ascii_case(suffix) => {
            &model[..at]
        }
        _ => model,
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use serde_json::json;

    use super::*;

    fn write(path: &Path, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn text(path: &Path) -> String {
        path.to_str().unwrap().to_owned()
    }

    #[test]
    fn local_settings_live_at_the_main_checkout_unless_that_is_home() {
        let scratch = tempfile::tempdir().unwrap();
        let root = scratch.path().join("repo");
        std::fs::create_dir_all(root.join(".git/worktrees/wt")).unwrap();
        write(&root.join(".git/worktrees/wt/commondir"), "../..\n");
        let worktree = scratch.path().join("wt");
        write(
            &worktree.join(".git"),
            &format!("gitdir: {}\n", text(&root.join(".git/worktrees/wt"))),
        );
        let nested = worktree.join("src");
        std::fs::create_dir_all(&nested).unwrap();
        let home = text(&scratch.path().join("home"));
        assert_eq!(local_settings_directory(&text(&nested), &home), text(&root));
        // A repository at the home folder keeps local settings in cwd.
        assert_eq!(
            local_settings_directory(&text(&nested), &text(&root)),
            text(&nested)
        );
        let outside = scratch.path().join("plain");
        std::fs::create_dir_all(&outside).unwrap();
        assert_eq!(
            local_settings_directory(&text(&outside), &home),
            text(&outside)
        );
    }

    #[test]
    fn settings_env_beats_the_process_in_claude_codes_order() {
        let scratch = tempfile::tempdir().unwrap();
        let cwd = scratch.path().join("project");
        std::fs::create_dir_all(cwd.join(".git")).unwrap();
        let claude_home = scratch.path().join("claude");
        write(
            &claude_home.join("settings.json"),
            r#"{ "env": { "A": "user", "B": "user" } }"#,
        );
        write(
            &cwd.join(".claude/settings.json"),
            r#"{ "env": { "A": "project", }, // lenient
            }"#,
        );
        let environment = json!({ "A": "process", "C": "process" });
        let reader = SettingsReader {
            home: "/nowhere",
            claude_home: &text(&claude_home),
            environment: environment.as_object().unwrap(),
        };
        let cwd = text(&cwd);
        assert_eq!(
            reader.env(Some(&cwd), None, "A").as_deref(),
            Some("project")
        );
        assert_eq!(reader.env(Some(&cwd), None, "B").as_deref(), Some("user"));
        assert_eq!(
            reader.env(Some(&cwd), None, "C").as_deref(),
            Some("process")
        );
        let launch = json!({ "env": { "A": "launch" } });
        assert_eq!(
            reader.env(Some(&cwd), launch.as_object(), "A").as_deref(),
            Some("launch")
        );
    }

    #[test]
    fn the_compact_window_follows_the_first_source_that_sets_it() {
        let scratch = tempfile::tempdir().unwrap();
        let cwd = scratch.path().join("project");
        std::fs::create_dir_all(&cwd).unwrap();
        let claude_home = scratch.path().join("claude");
        write(
            &claude_home.join("settings.json"),
            r#"{ "autoCompactWindow": 400000, "modelSettings": { "claude-opus-5-5": { "autoCompactWindow": 250000 } } }"#,
        );
        let empty = Map::new();
        let reader = SettingsReader {
            home: "/nowhere",
            claude_home: &text(&claude_home),
            environment: &empty,
        };
        let cwd = text(&cwd);
        let window = |model: &str, launch: Option<&Value>, instance: &str| {
            reader.auto_compact_window(
                Some(&cwd),
                model,
                launch.and_then(Value::as_object),
                instance,
            )
        };
        assert_eq!(window("claude-opus-5-5[1M]", None, ""), "250000");
        assert_eq!(window("claude-sonnet-5-5", None, ""), "400000");
        assert_eq!(window("claude-sonnet-5-5", None, "300000"), "300000");
        // Out of range, the variable is ignored; in range, it wins over the keys.
        let env = |value: &str| json!({ "env": { "CLAUDE_CODE_AUTO_COMPACT_WINDOW": value } });
        assert_eq!(
            window("claude-sonnet-5-5", Some(&env("5000")), ""),
            "400000"
        );
        assert_eq!(
            window("claude-sonnet-5-5", Some(&env("150000")), ""),
            "150000"
        );
        // "auto" for the model means Claude's own default.
        let auto =
            json!({ "modelSettings": { "claude-sonnet-5-5": { "autoCompactWindow": "auto" } } });
        assert_eq!(window("claude-sonnet-5-5", Some(&auto), ""), "");
        // Compaction turned off reports no window, even with the instance's.
        let off = json!({ "env": { "DISABLE_AUTO_COMPACT": " Yes " } });
        assert_eq!(window("claude-sonnet-5-5", Some(&off), "300000"), "");
        let disabled = json!({ "autoCompactEnabled": false });
        assert_eq!(window("claude-sonnet-5-5", Some(&disabled), "300000"), "");
    }

    #[test]
    fn launch_settings_and_the_append_file_say_what_to_fix() {
        let scratch = tempfile::tempdir().unwrap();
        let cwd = text(scratch.path());
        write(&scratch.path().join("s.json"), r#"{ "model": "x", }"#);
        write(&scratch.path().join("prompt.md"), "Be brief.\n");
        let empty = Map::new();
        let reader = SettingsReader {
            home: &cwd,
            claude_home: "/nowhere",
            environment: &empty,
        };
        assert_eq!(
            reader.launch_arg_settings("--settings ~/s.json", None),
            Ok(Some(json!({ "model": "x" }).as_object().unwrap().clone()))
        );
        assert_eq!(
            reader.launch_arg_settings(r#"--settings '{"a": 1}'"#, None),
            Ok(Some(json!({ "a": 1 }).as_object().unwrap().clone()))
        );
        assert_eq!(reader.launch_arg_settings("--model x", None), Ok(None));
        let error = reader
            .launch_arg_settings("--settings missing.json", Some(&cwd))
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            format!(
                "Claude could not read the --settings launch argument at {cwd}/missing.json as a JSON object. Fix it in the Claude launch arguments, then send the message again."
            )
        );
        // Malformed inline JSON never lands in the message.
        assert_eq!(
            reader.launch_arg_settings("--settings '{secret'", None),
            Err(LaunchArgError::Settings { path: None })
        );

        assert_eq!(
            reader.append_system_prompt_file("--append-system-prompt-file prompt.md", Some(&cwd)),
            Ok(Some("Be brief.\n".into()))
        );
        assert_eq!(
            reader
                .append_system_prompt_file("--append-system-prompt-file=", Some(&cwd))
                .unwrap_err()
                .to_string(),
            "The --append-system-prompt-file launch argument has no file path. Add it after the flag in the Claude launch arguments, then send the message again."
        );
        assert_eq!(
            reader.append_system_prompt_file("--append-system-prompt", Some(&cwd)),
            Err(LaunchArgError::AppendMissingValue {
                flag: "--append-system-prompt"
            })
        );
        assert_eq!(
            reader.append_system_prompt_file(r#"--append-system-prompt """#, Some(&cwd)),
            Ok(None)
        );
    }

    #[test]
    fn the_subagent_cache_ttl_takes_only_what_claude_code_takes() {
        let scratch = tempfile::tempdir().unwrap();
        write(
            &scratch.path().join("settings.json"),
            r#"{ "subagentPromptCacheTtl": "1h" }"#,
        );
        let environment = json!({ "CLAUDE_CODE_SUBAGENT_PROMPT_CACHE_TTL": "2h" });
        let reader = SettingsReader {
            home: "/nowhere",
            claude_home: &text(scratch.path()),
            environment: environment.as_object().unwrap(),
        };
        assert_eq!(reader.subagent_prompt_cache_ttl(None, false), None);
        assert_eq!(
            reader.subagent_prompt_cache_ttl(None, true).as_deref(),
            Some("1h")
        );
        let resolved = json!({ "subagentPromptCacheTtl": "5m" });
        assert_eq!(
            reader
                .subagent_prompt_cache_ttl(Some(&resolved), true)
                .as_deref(),
            Some("5m")
        );
    }

    #[test]
    fn mode_files_fail_closed_on_a_shape_the_mode_keys_do_not_take() {
        let scratch = tempfile::tempdir().unwrap();
        let empty = Map::new();
        let claude_home = text(scratch.path());
        let reader = SettingsReader {
            home: "/nowhere",
            claude_home: &claude_home,
            environment: &empty,
        };
        assert_eq!(
            reader.mode_files(true),
            Ok(ModeFiles {
                remote: json!({}),
                home: json!({}),
            })
        );
        write(
            &scratch.path().join("settings.json"),
            r#"{ "disableAutoMode": "yes" }"#,
        );
        assert!(reader.mode_files(false).is_ok());
        assert_eq!(
            reader.mode_files(true),
            Err(ModeFilesError {
                path: format!("{claude_home}/settings.json")
            })
        );
    }
}
