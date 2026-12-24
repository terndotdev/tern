//! A managed instance's private agy profile, ported from upstream's `antigravityAuthSupport.ts`:
//! the sign-in method's settings, the environment agy runs with, the browser helper that hands a
//! sign-in link back to tern instead of opening a browser, and the profile folders with the
//! user's own skills and rules linked in.
//!
//! The helper is tern-server itself (`tern-server antigravity-browser-helper <url>`, see
//! [`run_browser_helper`]), where upstream runs a Node one-liner, so Antigravity needs no Node.

use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use serde_json::{Map, Value, json};
use tern_server_acp_core::rpc::AcpError;
use tern_server_paths::{access, links};
use tokio::io::AsyncReadExt;

use super::auth::ANTIGRAVITY_AUTH_BROWSER_MARKER;

#[cfg(any(windows, test))]
mod copies;

/// The subcommand of tern-server that stands in for a browser.
pub const BROWSER_HELPER_SUBCOMMAND: &str = "antigravity-browser-helper";
const BROWSER_PREFLIGHT_URL: &str = "https://example.invalid/tern-antigravity-browser-preflight";
const PREFLIGHT_TIMEOUT: Duration = Duration::from_secs(30);
const PREFLIGHT_OUTPUT_LIMIT: usize = 4_096;

/// `removedEnvironmentKeys`, compared in upper case.
const REMOVED_ENVIRONMENT_KEYS: [&str; 18] = [
    "GEMINI_API_KEY",
    "GOOGLE_API_KEY",
    "GOOGLE_APPLICATION_CREDENTIALS",
    "GOOGLE_CLOUD_PROJECT",
    "GOOGLE_CLOUD_LOCATION",
    "GOOGLE_CLOUD_QUOTA_PROJECT",
    "GOOGLE_GENAI_USE_VERTEXAI",
    "GCLOUD_PROJECT",
    "CLOUDSDK_CORE_PROJECT",
    "AGY_ACP_CCPA_PROJECT",
    "AGY_ACP_ENABLE_OAUTH",
    "GEMINI_HOME",
    "AGY_ACP_FORCE_FILE_STORAGE",
    "AGY_CLI_DISABLE_AUTO_UPDATE",
    "BROWSER",
    "PYTHONUNBUFFERED",
    "ELECTRON_RUN_AS_NODE",
    // An inherited pipe whose owner exited makes Electron-as-Node print Crashpad errors.
    "CHROME_CRASHPAD_PIPE_NAME",
];

/// How a managed instance signs in (`AntigravityAuthConfig`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AuthConfig {
    /// `oauth-personal`, `oauth-business`, `gemini-api-key` or `agent-platform`.
    pub method: String,
    pub api_key: String,
    pub gcp_project: String,
    pub gcp_location: String,
}

impl AuthConfig {
    /// `antigravityAuthUsesBrowser`.
    pub fn uses_browser(&self) -> bool {
        matches!(self.method.as_str(), "oauth-personal" | "oauth-business")
    }

    /// `antigravityAuthLabel`.
    pub fn label(&self) -> &'static str {
        match self.method.as_str() {
            "oauth-business" => "Gemini Enterprise",
            "gemini-api-key" => "Gemini API key",
            "agent-platform" => "Agent Platform",
            _ => "Google account",
        }
    }

    /// `antigravityAuthConfigIssue`: why the settings cannot sign in, when they cannot.
    pub fn issue(&self) -> Option<&'static str> {
        let has_gcp = !self.gcp_project.is_empty() && !self.gcp_location.is_empty();
        match self.method.as_str() {
            "oauth-business" if !has_gcp => Some(
                "Gemini Enterprise needs a GCP project and location in the Antigravity provider settings.",
            ),
            "gemini-api-key" if self.api_key.is_empty() => {
                Some("Enter a Gemini API key in the Antigravity provider settings.")
            }
            "agent-platform" if self.api_key.is_empty() && !has_gcp => Some(
                "Agent Platform needs an API key, or a GCP project and location, in the Antigravity provider settings.",
            ),
            _ => None,
        }
    }

    /// `antigravityProfileSettings`: `antigravity-acp/settings.json`, which names the method so
    /// a native logout clears only its credentials. Never holds a credential.
    pub fn profile_settings(&self) -> String {
        let mut gcp = Map::new();
        if !self.gcp_project.is_empty() {
            gcp.insert("project".into(), json!(self.gcp_project));
        }
        if !self.gcp_location.is_empty() {
            gcp.insert("location".into(), json!(self.gcp_location));
        }
        let mut settings = json!({ "auth": { "type": self.method } });
        if !gcp.is_empty() {
            settings["gcp"] = Value::Object(gcp);
        }
        format!("{settings}\n")
    }
}

/// A prepared profile (`AntigravityProfile`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Profile {
    pub gemini_home: PathBuf,
    pub acp_directory: PathBuf,
    pub temp_directory: PathBuf,
    /// `BROWSER`.
    pub browser_command: String,
    pub ca_bundle: Option<PathBuf>,
}

impl Profile {
    /// `buildAntigravityAcpSpawnInput`'s arguments. The CLI joins the app data folder beneath
    /// `--gemini-dir`, even an absolute one.
    pub fn spawn_args(&self) -> Vec<String> {
        vec![
            "acp".into(),
            "--gemini-dir".into(),
            self.gemini_home.display().to_string(),
            "--app-data-dir".into(),
            "antigravity-acp".into(),
        ]
    }

    /// `antigravityEnvironment`: `base` without credentials and the variables agy must not
    /// inherit, with the profile's.
    pub fn environment(
        &self,
        base: &HashMap<String, String>,
        auth: &AuthConfig,
        run_temp: Option<&Path>,
    ) -> HashMap<String, String> {
        let mut env: HashMap<String, String> = base
            .iter()
            .filter(|(key, _)| !REMOVED_ENVIRONMENT_KEYS.contains(&key.to_uppercase().as_str()))
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect();
        // The GCP pair goes to settings.json, since GOOGLE_API_KEY takes precedence in the
        // environment.
        match auth.method.as_str() {
            "gemini-api-key" if !auth.api_key.is_empty() => {
                env.insert("GEMINI_API_KEY".into(), auth.api_key.clone());
            }
            "agent-platform" if !auth.api_key.is_empty() => {
                env.insert("GOOGLE_API_KEY".into(), auth.api_key.clone());
            }
            _ => {}
        }
        if let Some(bundle) = &self.ca_bundle
            && !base.contains_key("SSL_CERT_FILE")
            && !base.contains_key("SSL_CERT_DIR")
        {
            env.insert("SSL_CERT_FILE".into(), bundle.display().to_string());
        }
        // Request the same file storage as managed usage. Keep the SSH hint for older CLIs.
        if auth.method == "oauth-personal" {
            const FILE_STORAGE: &str = "AGY_CLI_FORCE_FILE_TOKEN_STORAGE";
            env.retain(|key, _| !key.eq_ignore_ascii_case(FILE_STORAGE));
            env.insert(FILE_STORAGE.into(), "true".into());
            let ssh = base
                .get("SSH_CONNECTION")
                .filter(|value| !value.is_empty())
                .cloned()
                .unwrap_or_else(|| "127.0.0.1 0 127.0.0.1 0".into());
            env.insert("SSH_CONNECTION".into(), ssh);
        }
        let temp = run_temp
            .unwrap_or(&self.temp_directory)
            .display()
            .to_string();
        for (key, value) in [
            ("GEMINI_HOME", self.gemini_home.display().to_string()),
            ("AGY_ACP_FORCE_FILE_STORAGE", "1".into()),
            // agy's docs say "true"; the interactive CLI keeps updating itself with "1".
            ("AGY_CLI_DISABLE_AUTO_UPDATE", "true".into()),
            ("BROWSER", self.browser_command.clone()),
            ("PYTHONUNBUFFERED", "1".into()),
            ("ELECTRON_RUN_AS_NODE", "1".into()),
        ] {
            env.insert(key.into(), value);
        }
        if cfg!(windows) {
            env.insert("TEMP".into(), temp.clone());
            env.insert("TMP".into(), temp);
        } else {
            env.insert("TMPDIR".into(), temp);
        }
        env
    }
}

/// What runs as the browser: a program and the arguments before the link.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrowserHelper {
    pub program: PathBuf,
    pub args: Vec<String>,
}

impl BrowserHelper {
    /// tern-server's own subcommand.
    pub fn tern_server(executable: PathBuf) -> Self {
        Self {
            program: executable,
            args: vec![BROWSER_HELPER_SUBCOMMAND.into()],
        }
    }

    /// The `BROWSER` value, each word single-quoted for Python's `shlex`. Python splits
    /// `BROWSER` on the path separator before it reads quotes, so a path with one cannot work.
    fn command(&self) -> Result<String, AcpError> {
        let program = self.program.display().to_string();
        // As upstream writes it: Windows takes both, and Python may read a `\` as an escape.
        let program = if cfg!(windows) {
            program.replace('\\', "/")
        } else {
            program
        };
        let quote = |word: &str| format!("'{}'", word.replace('\'', r#"'"'"'"#));
        let command = std::iter::once(program.as_str())
            .chain(self.args.iter().map(String::as_str))
            .chain(["%s"])
            .map(quote)
            .collect::<Vec<_>>()
            .join(" ");
        let separator = if cfg!(windows) { ';' } else { ':' };
        if command.contains(separator)
            || ["\r", "\n", "\0", "%s"]
                .iter()
                .any(|bad| program.contains(bad))
        {
            return Err(AcpError::transport(
                "The tern runtime path cannot be used to suppress Antigravity browser launches.",
            ));
        }
        Ok(command)
    }
}

/// `tern-server antigravity-browser-helper <url>`: prints the link agy asked to open where the
/// session reads it, and succeeds even when nobody reads, so agy never falls back to a browser.
pub fn run_browser_helper(url: &str) -> i32 {
    let line = format!(
        "{ANTIGRAVITY_AUTH_BROWSER_MARKER}{}\n",
        serde_json::to_string(url).unwrap_or_default()
    );
    let _ = std::io::stderr().write_all(line.as_bytes());
    0
}

/// What [`prepare_profile`] prepares.
pub struct ProfileInput<'a> {
    pub profile_directory: &'a Path,
    pub base_env: &'a HashMap<String, String>,
    pub auth: &'a AuthConfig,
    /// The user's home, whose `~/.gemini` holds the skills and rules linked in.
    pub user_home: &'a Path,
    pub temp_directory: Option<&'a Path>,
    pub helper: &'a BrowserHelper,
}

/// `prepareAntigravityProfile`: checks the browser helper, makes the profile's folders private,
/// writes its settings and links the user's configuration in. Runs before every managed spawn.
pub async fn prepare_profile(input: ProfileInput<'_>) -> Result<Profile, AcpError> {
    let browser_command = input.helper.command()?;
    let gemini_home = std::path::absolute(input.profile_directory)
        .unwrap_or_else(|_| input.profile_directory.to_path_buf());
    let acp_directory = gemini_home.join("antigravity-acp");
    let temp_directory = input
        .temp_directory
        .map_or_else(|| acp_directory.join("tmp"), Path::to_path_buf);
    let profile = Profile {
        ca_bundle: ca_bundle(input.base_env),
        gemini_home,
        acp_directory,
        temp_directory,
        browser_command,
    };
    let environment = profile.environment(input.base_env, input.auth, None);
    preflight(input.helper, environment).await?;
    let (prepared, settings, user_home) = (
        profile.clone(),
        input.auth.profile_settings(),
        input.user_home.to_path_buf(),
    );
    tokio::task::spawn_blocking(move || write_profile(&prepared, &settings, &user_home))
        .await
        .map_err(|_| {
            AcpError::transport("The Antigravity profile directory could not be created.")
        })??;
    Ok(profile)
}

/// Bundled Python may look for certificates where this Linux keeps none.
fn ca_bundle(base: &HashMap<String, String>) -> Option<PathBuf> {
    if !cfg!(target_os = "linux") {
        return None;
    }
    let nix = base.get("NIX_SSL_CERT_FILE").cloned();
    nix.into_iter()
        .chain(
            [
                "/etc/ssl/certs/ca-bundle.crt",
                "/etc/ssl/certs/ca-certificates.crt",
                "/etc/pki/tls/certs/ca-bundle.crt",
                "/etc/ssl/cert.pem",
            ]
            .map(String::from),
        )
        .map(PathBuf::from)
        .find(|candidate| candidate.is_absolute() && candidate.exists())
}

/// Runs the helper as agy would and checks it printed the link and nothing else.
async fn preflight(helper: &BrowserHelper, env: HashMap<String, String>) -> Result<(), AcpError> {
    let failed = || AcpError::transport("Antigravity browser suppression could not be verified.");
    let run = async {
        let mut command = tokio::process::Command::new(&helper.program);
        command
            .args(&helper.args)
            .arg(BROWSER_PREFLIGHT_URL)
            .env_clear()
            .envs(env)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = tern_server_process::spawn(&mut command).map_err(|_| failed())?;
        let limit = PREFLIGHT_OUTPUT_LIMIT as u64 + 1;
        let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
        let out = child.stdout.take().map(|pipe| pipe.take(limit));
        let err = child.stderr.take().map(|pipe| pipe.take(limit));
        let (status, _, _) = tokio::join!(
            child.wait(),
            async {
                if let Some(mut out) = out {
                    let _ = out.read_to_end(&mut stdout).await;
                }
            },
            async {
                if let Some(mut err) = err {
                    let _ = err.read_to_end(&mut stderr).await;
                }
            },
        );
        let expected = format!("{ANTIGRAVITY_AUTH_BROWSER_MARKER}\"{BROWSER_PREFLIGHT_URL}\"\n");
        let good = status.is_ok_and(|status| status.success())
            && stdout.is_empty()
            && stderr.len() <= PREFLIGHT_OUTPUT_LIMIT
            && stderr == expected.as_bytes();
        if good { Ok(()) } else { Err(failed()) }
    };
    tokio::time::timeout(PREFLIGHT_TIMEOUT, run)
        .await
        .map_err(|_| {
            AcpError::transport("Antigravity browser suppression verification timed out.")
        })?
}

fn write_profile(profile: &Profile, settings: &str, user_home: &Path) -> Result<(), AcpError> {
    for directory in [
        &profile.gemini_home,
        &profile.acp_directory,
        &profile.temp_directory,
    ] {
        std::fs::create_dir_all(directory).map_err(|_| {
            AcpError::transport("The Antigravity profile directory could not be created.")
        })?;
        access::keep_private(directory).map_err(|_| {
            AcpError::transport("The Antigravity profile directory permissions could not be set.")
        })?;
    }
    std::fs::write(profile.acp_directory.join("settings.json"), settings).map_err(|_| {
        AcpError::transport("The Antigravity profile settings could not be written.")
    })?;
    link_user_config(&profile.gemini_home, user_home);
    Ok(())
}

/// Where agy reads the user's own global skills in its home, in its order
/// (`antigravityUserSkillDirectories`).
const SKILL_FOLDERS: [&str; 2] = ["config/skills", "antigravity-cli/skills"];

/// [`SKILL_FOLDERS`] in `gemini_home`, the user's `~/.gemini` or what stands for it.
pub fn skill_folders(gemini_home: &Path) -> Vec<PathBuf> {
    SKILL_FOLDERS
        .map(|folder| gemini_home.join(folder.split('/').collect::<PathBuf>()))
        .to_vec()
}

/// `linkAntigravityUserConfig`: the private `GEMINI_HOME` keeps credentials, hooks and MCP
/// servers apart, while the user's global skills and rules in the real `~/.gemini` link in. A
/// link that cannot be made only warns.
fn link_user_config(profile: &Path, user_home: &Path) {
    let user = user_home.join(".gemini");
    let files = ["AGENTS.md", "GEMINI.md", "config/skills.json"];
    #[cfg(windows)]
    copies::refresh(profile, &user, &files);
    let linked = if cfg!(windows) { &[][..] } else { &files };
    for relative in SKILL_FOLDERS.iter().chain(linked) {
        let (link, target) = (profile.join(relative), user.join(relative));
        if let Err(error) = link_one(&link, &target) {
            tracing::warn!(link = %link.display(), %error, "Antigravity user configuration is not linked into the profile.");
        }
    }
}

fn link_one(link: &Path, target: &Path) -> std::io::Result<()> {
    // agy makes these folders itself, and its mkdir fails on a dangling link.
    if !target.exists() {
        if std::fs::read_link(link).is_ok() {
            links::remove(link)?;
        }
        return Ok(());
    }
    let existing = match std::fs::read_link(link) {
        Ok(value) => {
            let value = tern_server_paths::plain(value);
            Some(link.parent().unwrap_or(Path::new("/")).join(value))
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        // An empty folder is agy's placeholder from a launch without the link; rmdir refuses one
        // with content, so nothing added meanwhile is deleted.
        Err(error) => {
            std::fs::remove_dir(link).map_err(|_| error)?;
            None
        }
    };
    if existing.as_deref() == Some(target) {
        return Ok(());
    }
    if existing.is_some() {
        links::remove(link)?;
    }
    if let Some(parent) = link.parent() {
        std::fs::create_dir_all(parent)?;
    }
    links::make(target, link)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn auth(method: &str) -> AuthConfig {
        AuthConfig {
            method: method.into(),
            ..AuthConfig::default()
        }
    }

    #[test]
    fn the_settings_say_what_a_method_lacks() {
        assert_eq!(auth("oauth-personal").issue(), None);
        assert!(
            auth("oauth-business")
                .issue()
                .unwrap()
                .starts_with("Gemini Enterprise")
        );
        let key = AuthConfig {
            api_key: "k".into(),
            ..auth("agent-platform")
        };
        assert_eq!(key.issue(), None);
        assert!(auth("agent-platform").issue().is_some());
        let gcp = AuthConfig {
            gcp_project: "p".into(),
            ..auth("oauth-business")
        };
        assert_eq!(
            gcp.profile_settings(),
            "{\"auth\":{\"type\":\"oauth-business\"},\"gcp\":{\"project\":\"p\"}}\n"
        );
    }

    #[test]
    fn agy_runs_without_inherited_credentials_and_with_the_profiles_helper() {
        let profile = Profile {
            gemini_home: "/p".into(),
            acp_directory: "/p/antigravity-acp".into(),
            temp_directory: "/t".into(),
            browser_command: "'/tern' 'x' '%s'".into(),
            ca_bundle: None,
        };
        let base = HashMap::from([
            ("google_api_key".to_owned(), "leak".to_owned()),
            ("PATH".to_owned(), "/bin".to_owned()),
        ]);
        let key = AuthConfig {
            api_key: "k".into(),
            ..auth("gemini-api-key")
        };
        let env = profile.environment(&base, &key, Some(Path::new("/run")));
        assert!(!env.contains_key("google_api_key"));
        assert_eq!(env["GEMINI_API_KEY"], "k");
        assert!(!env.contains_key("SSH_CONNECTION"));
        assert_eq!(env["GEMINI_HOME"], "/p");
        assert_eq!(env["BROWSER"], "'/tern' 'x' '%s'");
        let temp = if cfg!(windows) { "TEMP" } else { "TMPDIR" };
        assert_eq!(env.get(temp).map(String::as_str), Some("/run"));
        let personal = profile.environment(&base, &auth("oauth-personal"), None);
        assert_eq!(personal["SSH_CONNECTION"], "127.0.0.1 0 127.0.0.1 0");
        assert_eq!(personal[temp], "/t");
    }

    #[test]
    fn a_managed_profile_reads_the_users_own_skills() {
        let scratch = tempfile::tempdir().unwrap();
        let root = tern_server_paths::canonicalize(scratch.path()).unwrap();
        let (home, profile) = (root.join("home"), root.join("profile"));
        for folder in skill_folders(&home.join(".gemini")) {
            std::fs::create_dir_all(folder.join("review")).unwrap();
            std::fs::write(folder.join("review").join("SKILL.md"), "mine").unwrap();
        }
        link_user_config(&profile, &home);
        for folder in skill_folders(&profile) {
            let skill = std::fs::read_to_string(folder.join("review").join("SKILL.md"));
            assert_eq!(skill.unwrap(), "mine");
        }
    }

    #[test]
    fn a_helper_path_python_would_split_is_refused() {
        let split = if cfg!(windows) {
            r"C:\Apps\te;rn"
        } else {
            "/Apps/te:rn"
        };
        let helper = BrowserHelper::tern_server(split.into());
        assert!(helper.command().is_err());
        let helper = BrowserHelper::tern_server("/Apps/it's".into());
        assert_eq!(
            helper.command().unwrap(),
            r#"'/Apps/it'"'"'s' 'antigravity-browser-helper' '%s'"#
        );
    }
}
