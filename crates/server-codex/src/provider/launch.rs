//! How a Codex process starts (`codexLaunchArgs.ts`, `codexProcessEnvironment` and
//! `probeCodexCliVersion` in `CodexProvider.ts`, `codex.prepareExistingLaunch` in the bridge).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::Duration;

use regex::Regex;
use serde_json::Value;
use tern_server_paths::programs;
use tern_server_provider::cli_args::tokenize;
use tern_server_provider::instance_environment::{expand_home_path, merge_instance_environment};

use super::settings::{HomeLayout, Settings};
use crate::ExistingSpawn;
use crate::managed_home::database_home;

/// When it is not blank, it replaces an instance's `launchArgs` entirely.
pub const LAUNCH_ARGS_VARIABLE: &str = "TERN_CODEX_LAUNCH_ARGS";
/// The originator Codex tailors its model catalog to; sessions and probes must agree, since
/// they share `models_cache.json`.
pub const ORIGINATOR: &str = "tern";
/// How long `codex --version` may take (`DEFAULT_TIMEOUT_MS`).
const VERSION_TIMEOUT_MS: u64 = 4_000;
/// What a `--version` run may print before it is cut.
const VERSION_OUTPUT_BYTES: usize = 8 * 1024 * 1024;

/// `resolveCodexLaunchArgs`.
pub fn resolve_launch_args(launch_args: &str, environment: &HashMap<String, String>) -> String {
    match environment
        .get(LAUNCH_ARGS_VARIABLE)
        .filter(|value| !value.trim().is_empty())
    {
        Some(value) => value.clone(),
        None => launch_args.trim().to_owned(),
    }
}

/// `codexUsesStrictConfig`.
pub fn uses_strict_config(launch_args: &str) -> bool {
    tokenize(launch_args)
        .iter()
        .any(|arg| arg == "--strict-config")
}

/// `codexAppServerArgs`: strict config refuses `thread_unload_delay_secs` before Codex 0.154,
/// so with it and an unknown or older version the setting stays out.
pub fn app_server_args(launch_args: &str, strict_config_version: Option<&str>) -> Vec<String> {
    use tern_server_provider::semver;
    let args = tokenize(launch_args);
    let set_unload_delay = !args.iter().any(|arg| arg == "--strict-config")
        || strict_config_version.is_some_and(|version| {
            semver::is_version(version)
                && semver::compare(version, "0.154.0") != std::cmp::Ordering::Less
        });
    let mut argv = vec!["app-server".to_owned()];
    if set_unload_delay {
        argv.extend(["-c".to_owned(), "thread_unload_delay_secs=0".to_owned()]);
    }
    argv.extend(args);
    argv
}

struct Filter {
    switches: &'static [&'static str],
    value_flags: &'static [&'static str],
    inline_prefixes: &'static [&'static str],
}

const MCP_LIST_FILTER: Filter = Filter {
    switches: &[],
    value_flags: &["--config", "-c", "--enable", "--disable", "--profile", "-p"],
    inline_prefixes: &[
        "--config=",
        "-c=",
        "--enable=",
        "--disable=",
        "--profile=",
        "-p=",
    ],
};

const EXEC_FILTER: Filter = Filter {
    switches: &["--strict-config", "--oss"],
    value_flags: &[
        "--config",
        "-c",
        "--enable",
        "--disable",
        "--local-provider",
        "--profile",
        "-p",
    ],
    inline_prefixes: &[
        "--config=",
        "-c=",
        "--enable=",
        "--disable=",
        "--local-provider=",
        "--profile=",
        "-p=",
    ],
};

/// `filterLaunchArgs`: only the flags a `codex exec` or `codex mcp list` takes.
fn filter(launch_args: &str, allowed: &Filter) -> Vec<String> {
    let args = tokenize(launch_args);
    let mut kept = Vec::new();
    let mut index = 0;
    while index < args.len() {
        let raw = &args[index];
        // `-cvalue` reads as `-c=value`.
        let arg = match raw.strip_prefix("-c").or_else(|| raw.strip_prefix("-p")) {
            Some(rest) if !rest.is_empty() && !rest.starts_with('=') => {
                format!("{}={rest}", &raw[..2])
            }
            _ => raw.clone(),
        };
        if allowed.switches.contains(&arg.as_str()) {
            kept.push(arg);
        } else if allowed.value_flags.contains(&arg.as_str()) {
            if let Some(value) = args.get(index + 1).filter(|value| !value.starts_with('-')) {
                kept.push(arg);
                kept.push(value.clone());
                index += 1;
            }
        } else if allowed
            .inline_prefixes
            .iter()
            .any(|prefix| arg.starts_with(prefix))
        {
            kept.push(arg);
        }
        index += 1;
    }
    kept
}

/// `omitFeatureEnables`: Codex applies `--enable` after trailing `-c` overrides.
fn omit_feature_enables(args: Vec<String>, features: &[&str]) -> Vec<String> {
    let disabled = |feature: &str| features.contains(&feature);
    (0..args.len())
        .filter(|&index| {
            let arg = &args[index];
            if let Some(feature) = arg.strip_prefix("--enable=") {
                return !disabled(feature);
            }
            if arg == "--enable" {
                return !disabled(args.get(index + 1).map_or("", String::as_str));
            }
            !(index > 0 && args[index - 1] == "--enable" && disabled(arg))
        })
        .map(|index| args[index].clone())
        .collect()
}

/// `codexExecLaunchArgs`.
pub fn exec_launch_args(launch_args: &str) -> Vec<String> {
    omit_feature_enables(
        filter(launch_args, &EXEC_FILTER),
        &["apps", "connectors", "plugins", "hooks", "codex_hooks"],
    )
}

/// `codexMcpListLaunchArgs`.
pub fn mcp_list_launch_args(launch_args: &str) -> Vec<String> {
    omit_feature_enables(
        filter(launch_args, &MCP_LIST_FILTER),
        &["apps", "connectors", "plugins"],
    )
}

/// `resolveProviderProbeTimeoutMs("codex", default)`: `TERN_CODEX_PROBE_TIMEOUT_MS` may extend
/// a probe's time, never shorten it.
pub fn probe_timeout(default_ms: u64, environment: &HashMap<String, String>) -> Duration {
    let configured = environment
        .get("TERN_CODEX_PROBE_TIMEOUT_MS")
        .and_then(|value| value.parse::<u64>().ok())
        .filter(|value| *value > default_ms && *value <= 2_147_483_647);
    Duration::from_millis(configured.unwrap_or(default_ms))
}

/// `providerProbeEnvironment`: a mise shim never downloads during a background probe.
pub fn probe_environment(environment: &HashMap<String, String>) -> HashMap<String, String> {
    let mut probe = environment.clone();
    probe.insert("MISE_OFFLINE".into(), "1".into());
    probe
}

/// `codexProcessEnvironment`: the originator first, so the environment may still override it,
/// and `CODEX_HOME` with its `~` expanded, since Codex refuses a literal one.
pub fn process_environment(
    environment: &HashMap<String, String>,
    home_path: Option<&str>,
) -> HashMap<String, String> {
    let mut process = HashMap::from([(
        "CODEX_INTERNAL_ORIGINATOR_OVERRIDE".to_owned(),
        ORIGINATOR.to_owned(),
    )]);
    process.extend(environment.clone());
    if let Some(home) = home_path.filter(|home| !home.is_empty()) {
        let home_dir = PathBuf::from(programs::home(environment).unwrap_or_default());
        process.insert("CODEX_HOME".into(), expand_home_path(home, &home_dir));
    }
    process
}

/// Tells a Codex that runs on `home` where its databases are, when that is in the `shared` home it
/// links to and it would not find them. A place the user set stays.
pub(crate) fn keep_databases_together(
    environment: &mut HashMap<String, String>,
    shared: &Path,
    home: &Path,
) {
    const VARIABLE: &str = "CODEX_SQLITE_HOME";
    if let Some(folder) = database_home(shared, home)
        && !environment
            .iter()
            .any(|(name, value)| name.eq_ignore_ascii_case(VARIABLE) && !value.trim().is_empty())
    {
        programs::set(environment, VARIABLE, folder.display().to_string());
    }
}

/// A Codex command with exactly `environment`, in `cwd`.
pub fn command(
    binary: &str,
    args: &[String],
    environment: &HashMap<String, String>,
    cwd: &Path,
) -> tokio::process::Command {
    let mut command = tokio::process::Command::new(programs::executable(binary, environment));
    command
        .args(args)
        .current_dir(cwd)
        .env_clear()
        .envs(environment)
        .stdin(std::process::Stdio::null());
    command
}

#[expect(
    clippy::expect_used,
    reason = "the fixed short regex uses supported syntax"
)]
static CLI_VERSION: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?:^|\s)v?(\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?)(?:\s|$)").expect("a valid pattern")
});

/// The version `codex --version` printed, prerelease kept so its compatibility stays unknown.
pub fn parse_cli_version(stdout: &str) -> Option<String> {
    CLI_VERSION
        .captures(stdout)
        .and_then(|captures| captures.get(1))
        .map(|version| version.as_str().to_owned())
}

/// `probeCodexCliVersion`: old CLIs can exit before `initialize` tells their version. Any
/// failure, a non-zero exit or the time running out reads as no version.
pub async fn cli_version(
    binary: &str,
    home_path: Option<&str>,
    cwd: &Path,
    environment: &HashMap<String, String>,
) -> Option<String> {
    let process = process_environment(environment, home_path);
    let mut command = command(binary, &["--version".to_owned()], &process, cwd);
    let timeout = probe_timeout(VERSION_TIMEOUT_MS, environment);
    let output = tokio::time::timeout(timeout, tern_server_process::check_output(&mut command))
        .await
        .ok()?
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let stdout = &output.stdout[..output.stdout.len().min(VERSION_OUTPUT_BYTES)];
    parse_cli_version(&String::from_utf8_lossy(stdout))
}

/// `resolveCodexAppServerArgs`: with `--strict-config`, the CLI's version decides first.
pub async fn resolve_app_server_args(
    binary: &str,
    home_path: Option<&str>,
    launch_args: &str,
    cwd: &Path,
    environment: &HashMap<String, String>,
) -> Vec<String> {
    let version = if uses_strict_config(launch_args) {
        cli_version(binary, home_path, cwd, environment).await
    } else {
        None
    };
    app_server_args(launch_args, version.as_deref())
}

/// What an existing instance runs with, from its settings entry and the server's environment.
pub struct Existing {
    pub settings: Settings,
    pub layout: HomeLayout,
    /// The instance's variables over the server's.
    pub environment: HashMap<String, String>,
    /// The executable, its `~` expanded.
    pub binary_path: String,
    /// The home Codex runs on, when one is set.
    pub home_path: Option<String>,
    /// The instance's launch arguments with the shadow home's, before the variable that
    /// replaces them.
    pub launch_args: String,
}

impl Existing {
    /// The instance `entry` (`{config, environment}`) on `host_environment`, its homes resolved
    /// against `cwd`.
    pub fn resolve(
        entry: &Value,
        host_environment: &HashMap<String, String>,
        cwd: &Path,
    ) -> Result<Self, String> {
        let settings = Settings::decode(&entry["config"])?;
        let mut environment = merge_instance_environment(&entry["environment"], host_environment);
        let home_dir = PathBuf::from(programs::home(&environment).unwrap_or_default());
        let home_path = match environment
            .get("CODEX_HOME")
            .filter(|home| settings.home_path.is_empty() && !home.trim().is_empty())
        {
            Some(home) => home.clone(),
            None => settings.home_path.clone(),
        };
        let layout = HomeLayout::resolve(&home_path, &settings.shadow_home_path, &home_dir, cwd);
        if let Some(home) = &layout.effective {
            keep_databases_together(&mut environment, &layout.shared, home);
        }
        Ok(Self {
            binary_path: expand_home_path(&settings.binary_path, &home_dir),
            home_path: layout
                .effective
                .as_ref()
                .map(|home| home.display().to_string()),
            launch_args: layout.launch_args(&settings.launch_args),
            settings,
            layout,
            environment,
        })
    }

    /// The launch arguments a process of this instance takes now.
    pub fn resolved_launch_args(&self) -> String {
        resolve_launch_args(&self.launch_args, &self.environment)
    }

    /// `codex.prepareExistingLaunch`: the shadow home made, then the app-server's command.
    pub async fn spawn(&self, cwd: &Path) -> Result<ExistingSpawn, String> {
        super::home::materialize(&self.layout).await?;
        let launch_args = self.resolved_launch_args();
        let args = resolve_app_server_args(
            &self.binary_path,
            self.home_path.as_deref(),
            &launch_args,
            cwd,
            &self.environment,
        )
        .await;
        Ok(ExistingSpawn {
            command: self.binary_path.clone(),
            args,
            home: self.home_path.clone(),
        })
    }
}

/// The one text a launch the settings cannot prepare fails with.
pub const EXISTING_LAUNCH_FAILED: &str =
    "Could not prepare the configured Codex installation. Check its provider settings.";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strict_config_keeps_the_unload_delay_only_for_a_known_new_cli() {
        assert_eq!(
            app_server_args("--x 'a b'", None),
            [
                "app-server",
                "-c",
                "thread_unload_delay_secs=0",
                "--x",
                "a b"
            ]
        );
        assert_eq!(
            app_server_args("--strict-config", Some("0.153.9")),
            ["app-server", "--strict-config"]
        );
        assert_eq!(app_server_args("--strict-config", None).len(), 2);
        assert_eq!(app_server_args("--strict-config", Some("0.154.0")).len(), 4);
        let environment =
            HashMap::from([(LAUNCH_ARGS_VARIABLE.to_owned(), " -p work ".to_owned())]);
        assert_eq!(resolve_launch_args("--mine", &environment), " -p work ");
        assert_eq!(resolve_launch_args(" --mine ", &HashMap::new()), "--mine");
    }

    #[test]
    fn exec_and_mcp_list_keep_only_the_flags_they_take() {
        let args = "--strict-config -cmodel=x --profile work --enable plugins --enable=hooks --enable web --sandbox x -p=y --oss";
        assert_eq!(
            exec_launch_args(args),
            [
                "--strict-config",
                "-c=model=x",
                "--profile",
                "work",
                "--enable",
                "web",
                "-p=y",
                "--oss"
            ]
        );
        assert_eq!(
            mcp_list_launch_args(args),
            [
                "-c=model=x",
                "--profile",
                "work",
                "--enable=hooks",
                "--enable",
                "web",
                "-p=y"
            ]
        );
    }

    #[test]
    fn a_probe_timeout_only_grows_and_the_version_keeps_its_prerelease() {
        let environment = |value: &str| {
            HashMap::from([("TERN_CODEX_PROBE_TIMEOUT_MS".to_owned(), value.to_owned())])
        };
        assert_eq!(
            probe_timeout(20_000, &environment("100")).as_millis(),
            20_000
        );
        assert_eq!(
            probe_timeout(20_000, &environment("30000")).as_millis(),
            30_000
        );
        assert_eq!(
            probe_timeout(20_000, &environment("1.5e4")).as_millis(),
            20_000
        );
        assert_eq!(
            parse_cli_version("codex-cli 0.160.0-alpha.1\n").as_deref(),
            Some("0.160.0-alpha.1")
        );
        assert_eq!(
            parse_cli_version("0.1.4161006").as_deref(),
            Some("0.1.4161006")
        );
        assert_eq!(parse_cli_version("codex-cli/0.1.0"), None);
    }
}
