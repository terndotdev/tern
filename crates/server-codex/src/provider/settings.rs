//! An instance's `config` as upstream decodes it (`CodexSettings` in `contracts/src/settings.ts`),
//! and the Codex homes it names (`Drivers/CodexHomeLayout.ts`, `CodexManagedHome.ts`).

use std::path::{Component, Path, PathBuf};

use serde_json::Value;
use tern_server_provider::instance_environment::expand_home_path;

/// The `config` of a Codex instance, trimmed and defaulted as upstream decodes it.
#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    /// `setupMode: "managed"`: tern installs Codex and signs in with ChatGPT itself.
    pub managed: bool,
    /// The executable; `codex` when blank.
    pub binary_path: String,
    /// `CODEX_HOME`, blank for Codex's own default.
    pub home_path: String,
    /// A home of the instance's own sign-in, which links everything else to `home_path`.
    pub shadow_home_path: String,
    /// More `codex app-server` arguments, split shell-like.
    pub launch_args: String,
    /// `customModels`: slugs, or `{slug, name?, capabilities?}`.
    pub custom_models: Vec<Value>,
}

fn text(config: &Value, key: &str) -> Result<String, String> {
    match config.get(key) {
        None | Some(Value::Null) => Ok(String::new()),
        Some(Value::String(text)) => Ok(text.trim().to_owned()),
        Some(_) => Err(format!("`{key}` must be a string.")),
    }
}

impl Settings {
    /// Decodes `config`, or says which field does not read.
    pub fn decode(config: &Value) -> Result<Self, String> {
        let managed = match config.get("setupMode") {
            None | Some(Value::Null) => false,
            Some(Value::String(mode)) if mode == "managed" => true,
            Some(Value::String(mode)) if mode == "existing" => false,
            Some(_) => return Err("`setupMode` must be \"managed\" or \"existing\".".into()),
        };
        let binary_path = text(config, "binaryPath")?;
        let custom_models = match config.get("customModels") {
            None | Some(Value::Null) => Vec::new(),
            Some(Value::Array(models)) => {
                for model in models {
                    let valid = model.as_str().is_some_and(|slug| !slug.trim().is_empty())
                        || model["slug"]
                            .as_str()
                            .is_some_and(|slug| !slug.trim().is_empty());
                    if !valid {
                        return Err("Each of `customModels` must be a slug or `{slug}`.".into());
                    }
                }
                models.clone()
            }
            Some(_) => return Err("`customModels` must be a list.".into()),
        };
        Ok(Self {
            managed,
            binary_path: if binary_path.is_empty() {
                "codex".into()
            } else {
                binary_path
            },
            home_path: text(config, "homePath")?,
            shadow_home_path: text(config, "shadowHomePath")?,
            launch_args: text(config, "launchArgs")?,
            custom_models,
        })
    }
}

/// How an instance's `CODEX_HOME` is laid out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// Codex runs on the shared home itself.
    Direct,
    /// Codex runs on a shadow home with its own `auth.json`, linked to the shared one.
    AuthOverlay,
}

/// `CodexHomeLayout`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HomeLayout {
    pub mode: Mode,
    pub shared: PathBuf,
    /// The home Codex runs on; none in direct mode without a configured home, where Codex picks
    /// its own default.
    pub effective: Option<PathBuf>,
    /// Instances on the same shared home continue each other's threads.
    pub continuation_key: String,
}

/// `path.resolve`: `path` against `cwd`, without `.` and `..`.
pub fn resolve_path(path: &str, cwd: &Path) -> PathBuf {
    let path = Path::new(path);
    let joined = if path.is_absolute() {
        path.to_owned()
    } else {
        cwd.join(path)
    };
    let mut resolved = PathBuf::new();
    for part in joined.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                resolved.pop();
            }
            other => resolved.push(other.as_os_str()),
        }
    }
    resolved
}

impl HomeLayout {
    /// `resolveCodexHomeLayout`, with `~` taken from `home_dir` and relative paths from `cwd`.
    pub fn resolve(home_path: &str, shadow_home_path: &str, home_dir: &Path, cwd: &Path) -> Self {
        let home_path = home_path.trim();
        let shared = if home_path.is_empty() {
            home_dir.join(".codex")
        } else {
            resolve_path(&expand_home_path(home_path, home_dir), cwd)
        };
        let continuation_key = format!("codex:home:{}", shared.display());
        let shadow = shadow_home_path.trim();
        if shadow.is_empty() {
            return Self {
                mode: Mode::Direct,
                effective: (!home_path.is_empty()).then(|| shared.clone()),
                shared,
                continuation_key,
            };
        }
        Self {
            mode: Mode::AuthOverlay,
            effective: Some(resolve_path(&expand_home_path(shadow, home_dir), cwd)),
            shared,
            continuation_key,
        }
    }

    /// `resolveManagedCodexHomeLayout`: every managed instance but the default one gets a shadow
    /// home of its own under the server's folder.
    pub fn managed(
        state_dir: &Path,
        instance_id: &str,
        settings: &Settings,
        home_dir: &Path,
        cwd: &Path,
    ) -> Self {
        let shadow = if !settings.shadow_home_path.is_empty() {
            settings.shadow_home_path.clone()
        } else if instance_id == "codex" {
            String::new()
        } else {
            state_dir
                .join("providers")
                .join("codex")
                .join(instance_id)
                .join("shadow")
                .display()
                .to_string()
        };
        Self::resolve(&settings.home_path, &shadow, home_dir, cwd)
    }

    /// The home whose `auth.json` holds the sign-in: the one reset credits and the sign-in
    /// watcher are keyed by.
    pub fn account_home(&self) -> &Path {
        self.effective.as_deref().unwrap_or(&self.shared)
    }

    /// `codexHomeLaunchArgs`: a shadow home keeps Codex's bundled plugins through its own `.tmp`
    /// link, ahead of the user's arguments so theirs still win.
    pub fn launch_args(&self, launch_args: &str) -> String {
        let Some(home) = self
            .effective
            .as_ref()
            .filter(|_| self.mode == Mode::AuthOverlay)
        else {
            return launch_args.to_owned();
        };
        let source = home
            .join(".tmp")
            .join("bundled-marketplaces")
            .join("openai-bundled");
        let setting = format!(
            "marketplaces.openai-bundled.source={}",
            Value::String(source.display().to_string())
        );
        let quoted = setting.chars().fold(String::from("\""), |mut quoted, c| {
            if matches!(c, '"' | '\\' | '$' | '`') {
                quoted.push('\\');
            }
            quoted.push(c);
            quoted
        }) + "\"";
        if launch_args.is_empty() {
            format!("-c {quoted}")
        } else {
            format!("-c {quoted} {launch_args}")
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_config_reads_with_upstreams_defaults_and_refuses_what_does_not_read() {
        let settings =
            Settings::decode(&json!({ "binaryPath": "  ", "homePath": " ~/c " })).unwrap();
        assert_eq!(settings.binary_path, "codex");
        assert_eq!(settings.home_path, "~/c");
        assert!(!settings.managed);
        assert!(
            Settings::decode(&json!({ "setupMode": "managed" }))
                .unwrap()
                .managed
        );
        assert!(Settings::decode(&json!({ "setupMode": "cloud" })).is_err());
        assert!(Settings::decode(&json!({ "launchArgs": 3 })).is_err());
        assert!(Settings::decode(&json!({ "customModels": [{ "name": "x" }] })).is_err());
    }

    #[test]
    fn a_shadow_home_overlays_the_shared_one_and_keeps_its_bundled_plugins() {
        let home = Path::new("/home/me");
        let cwd = Path::new("/srv");
        let direct = HomeLayout::resolve("", "", home, cwd);
        assert_eq!(direct.effective, None);
        assert_eq!(direct.continuation_key, "codex:home:/home/me/.codex");
        assert_eq!(direct.launch_args("--x"), "--x");

        let overlay = HomeLayout::resolve("~/shared", "work/./shadow/../s", home, cwd);
        assert_eq!(overlay.mode, Mode::AuthOverlay);
        assert_eq!(overlay.effective.as_deref(), Some(Path::new("/srv/work/s")));
        assert_eq!(
            overlay.launch_args("--x"),
            r#"-c "marketplaces.openai-bundled.source=\"/srv/work/s/.tmp/bundled-marketplaces/openai-bundled\"" --x"#
        );
        let tokens = tern_server_provider::cli_args::tokenize(&overlay.launch_args(""));
        assert_eq!(
            tokens[1],
            r#"marketplaces.openai-bundled.source="/srv/work/s/.tmp/bundled-marketplaces/openai-bundled""#
        );

        let settings = Settings::decode(&json!({})).unwrap();
        let state = Path::new("/base/userdata");
        assert_eq!(
            HomeLayout::managed(state, "work", &settings, home, cwd).effective,
            Some(PathBuf::from("/base/userdata/providers/codex/work/shadow"))
        );
        assert_eq!(
            HomeLayout::managed(state, "codex", &settings, home, cwd).mode,
            Mode::Direct
        );
    }
}
