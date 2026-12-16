use std::{
    ffi::{OsStr, OsString},
    io,
    path::{Path, PathBuf},
    time::Duration,
};

use hyper::{HeaderMap, Method, StatusCode};
use ring::digest::{SHA256, digest};
use serde_json::{Value, json};
use url::Url;

use crate::cloud::{Http, bearer, origin, private_write};
use crate::host::{DeviceTool, HostResult, operation, unavailable};
use crate::hub::ProcessLimits;
use crate::local::tools::Tools;
use crate::process::Processes;
use crate::{DeviceService, Session, enabled};

#[derive(Clone)]
pub(crate) struct Endpoint {
    pub url: Url,
    pub token: String,
}

impl Endpoint {
    pub fn new(base: &str, token: &str, https: bool) -> Option<Self> {
        if token.is_empty() {
            return None;
        }
        bearer(token)?;
        let url = origin(base.trim_end_matches('/'), https)?;
        Some(Self {
            url,
            token: token.into(),
        })
    }

    pub fn write(&self, path: &Path, state_dir: Option<&Path>) -> io::Result<()> {
        let mut record = json!({
            "daemonBaseUrl": self.url.as_str().trim_end_matches('/'),
            "daemonAuthToken": self.token,
        });
        if let Some(dir) = state_dir {
            record["stateDir"] = json!(dir);
        }
        let bytes = serde_json::to_vec(&record)?;
        private_write(path, &bytes)
    }

    pub async fn healthy(&self, http: &Http) -> bool {
        let Ok(uri) = self.route("health") else {
            return false;
        };
        tokio::time::timeout(
            Duration::from_secs(2),
            http.request(Method::GET, uri, HeaderMap::new(), None, 64 * 1024),
        )
        .await
        .is_ok_and(|response| response.is_ok_and(|(status, _)| status == StatusCode::OK))
    }

    fn route(&self, path: &str) -> Result<hyper::Uri, hyper::http::uri::InvalidUri> {
        format!("{}/{path}", self.url.as_str().trim_end_matches('/')).parse()
    }
}

pub struct Binding {
    endpoint: Endpoint,
    agent_device_id: Option<String>,
    shared: Option<Shared>,
    per_device: bool,
}

struct Shared {
    session: String,
    state_dir: PathBuf,
    install_directory: PathBuf,
}

impl Binding {
    pub(crate) fn host(endpoint: Endpoint, id: String) -> Self {
        Self {
            endpoint,
            agent_device_id: Some(id),
            shared: None,
            per_device: false,
        }
    }

    pub(crate) fn device(endpoint: Endpoint, id: String) -> Self {
        Self {
            per_device: true,
            ..Self::host(endpoint, id)
        }
    }

    pub(crate) fn shared(
        endpoint: Endpoint,
        session: String,
        state_dir: PathBuf,
        install_directory: PathBuf,
    ) -> Self {
        Self {
            endpoint,
            agent_device_id: None,
            shared: Some(Shared {
                session,
                state_dir,
                install_directory,
            }),
            per_device: true,
        }
    }
}

/// The device toolkit uses these paths and arguments in the invoking agent's shell.
pub struct AgentTarget {
    pub agent_device_id: Option<String>,
    pub session: String,
    pub args: Vec<OsString>,
    pub launcher: PathBuf,
    pub shim_dir: PathBuf,
    pub install_directory: Option<PathBuf>,
}

#[derive(Clone)]
pub(crate) struct Cli {
    tools: Tools,
    processes: Processes,
}

impl Cli {
    pub fn new(base: &Path, processes: Processes) -> Self {
        Self {
            tools: Tools::new(base),
            processes,
        }
    }

    pub fn installed(&self) -> bool {
        self.tools.installed(DeviceTool::Agent)
    }

    pub async fn ensure(&self) -> HostResult<(PathBuf, PathBuf)> {
        let (node, processes) = self.processes.node_and_tools_path();
        let node = node.ok_or_else(|| {
            operation(
                "install agent-device",
                "command_failed",
                json!("Node.js is required."),
            )
        })?;
        let entry = self.tools.ensure(DeviceTool::Agent, &processes).await?;
        Ok((node, entry))
    }

    pub fn environment(&self, cwd: &Path) -> Processes {
        let mut processes = self.processes.node_and_tools_path().1;
        processes.cwd = cwd.to_owned();
        processes
            .env
            .retain(|name, _| !name.to_string_lossy().starts_with("AGENT_DEVICE_"));
        processes.env.extend([
            ("ELECTRON_RUN_AS_NODE".into(), "1".into()),
            ("AGENT_DEVICE_NO_UPDATE_NOTIFIER".into(), "1".into()),
            ("NO_COLOR".into(), "1".into()),
        ]);
        processes
    }

    pub async fn run(&self, cwd: &Path, args: &[&OsStr], timeout: Duration) -> Result<(), ()> {
        let (node, entry) = self.ensure().await.map_err(|_| ())?;
        let mut command = vec![entry.as_os_str()];
        command.extend_from_slice(args);
        run_cli(&self.environment(cwd), &node, &command, timeout).await
    }
}

pub(crate) async fn run_cli(
    processes: &Processes,
    node: &Path,
    command: &[&OsStr],
    timeout: Duration,
) -> Result<(), ()> {
    processes
        .capture(
            node.as_os_str(),
            command,
            ProcessLimits {
                timeout,
                max_output_bytes: 1024 * 1024,
            },
        )
        .await
        .ok()
        .filter(|result| result.code == 0)
        .map(|_| ())
        .ok_or(())
}

pub(crate) async fn release(http: &Http, endpoint: &Endpoint, claim: &Session) -> HostResult<()> {
    let session = session_key(claim);
    let error = || {
        operation(
            "close",
            "request_failed",
            json!("agent-device did not confirm the session release."),
        )
    };
    let uri = endpoint.route("rpc").map_err(|_| error())?;
    let request = json!({
        "jsonrpc": "2.0", "id": session, "method": "agent_device.command",
        "params": { "command": "close", "session": session, "positionals": [], "flags": {} },
    });
    let headers = bearer(&endpoint.token).ok_or_else(error)?;
    let (status, data) = http
        .request(Method::POST, uri, headers, Some(&request), 1024 * 1024)
        .await
        .map_err(|_| error())?;
    let value: Value = serde_json::from_slice(&data).map_err(|_| error())?;
    // The daemon can return just the close outcome. If it includes an
    // envelope, it must identify this request, never another session.
    if value.get("jsonrpc").is_some_and(|version| version != "2.0")
        || value.get("id").is_some_and(|id| id != &session)
        || value.get("result").is_some() == value.get("error").is_some()
    {
        return Err(error());
    }
    if (status.is_success() && value["result"]["ok"] == true)
        || ((status.is_success() || status == StatusCode::NOT_FOUND)
            && value["error"]["data"]["code"] == "SESSION_NOT_FOUND")
    {
        Ok(())
    } else {
        Err(error())
    }
}

pub(crate) fn session_key(claim: &Session) -> String {
    format!(
        "tern-{}",
        stable_key(&json!([claim.thread_id, claim.host_id, claim.device_id]).to_string())
    )
}

fn stable_key(value: &str) -> String {
    use std::fmt::Write;
    let hash = digest(&SHA256, value.as_bytes());
    let mut value = String::with_capacity(24);
    for byte in &hash.as_ref()[..12] {
        let _ = write!(value, "{byte:02x}");
    }
    value
}

/// A restarted server has no live device claims, so its old launchers must not be reused.
pub(crate) fn prune_launchers(state_dir: &Path) {
    let device = state_dir.join("device");
    if !std::fs::symlink_metadata(&device).is_ok_and(|meta| meta.is_dir()) {
        return;
    }
    let targets = device.join("targets");
    if let Err(error) = std::fs::remove_dir_all(targets)
        && error.kind() != io::ErrorKind::NotFound
    {
        tracing::warn!("could not remove stale agent-device launchers");
    }
}

impl DeviceService {
    pub(crate) fn check_agent_access(&self) -> HostResult<()> {
        let settings = self.settings.current();
        if !enabled(&settings, "enableDeviceSupport")
            || !enabled(&settings, "enableAgentDeviceAccess")
        {
            return Err(json!({
                "_tag": "DeviceHostUnavailableError", "hostId": crate::LOCAL_HOST_ID,
                "reason": "Enable device support and agent device access first.",
            }));
        }
        Ok(())
    }

    pub fn agent_snapshot(&self) -> Value {
        self.state.agent_wire()
    }

    pub async fn agent_ready(&self, host_id: &str) -> HostResult<bool> {
        let _lifecycle = self.lifecycle.lock().await;
        self.sync_config().await?;
        self.check_agent_access()?;
        let (summary, _) = self.host(host_id)?;
        if summary.kind == crate::HostKind::Local && !summary.platforms.iter().any(|p| p.available)
        {
            return Ok(false);
        }
        if let Some(registry) = &self.registry {
            registry.cli.ensure().await?;
        }
        Ok(true)
    }

    pub async fn agent_launcher(
        &self,
        thread_id: &str,
        host_id: &str,
        device_id: &str,
    ) -> HostResult<Option<PathBuf>> {
        let _lifecycle = self.lifecycle.lock().await;
        self.sync_config().await?;
        self.check_agent_access()?;
        let Some(claim) = self.state.snapshot().sessions.into_iter().find(|claim| {
            claim.thread_id == thread_id && claim.host_id == host_id && claim.device_id == device_id
        }) else {
            return Ok(None);
        };
        let Some(registry) = &self.registry else {
            return Ok(None);
        };
        let path = TargetFiles::new(&registry.state_dir, &claim)
            .launcher_dir
            .join(if cfg!(windows) {
                "agent-device.cmd"
            } else {
                "agent-device"
            });
        Ok(path.is_file().then_some(path))
    }

    /// Resolve credentials and a scoped launcher only for an existing live claim.
    pub async fn agent_target(
        &self,
        thread_id: &str,
        host_id: &str,
        device_id: &str,
    ) -> HostResult<AgentTarget> {
        let _lifecycle = self.lifecycle.lock().await;
        self.sync_config().await?;
        let (summary, host) = self.host(host_id)?;
        self.check_agent_access()?;
        let claim = self
            .state
            .snapshot()
            .sessions
            .into_iter()
            .find(|claim| {
                claim.thread_id == thread_id
                    && claim.host_id == host_id
                    && claim.device_id == device_id
            })
            .ok_or_else(|| unavailable(&summary, "Open the device for this thread first."))?;
        let registry = self
            .registry
            .as_ref()
            .ok_or_else(|| unavailable(&summary, "Agent launchers are unavailable."))?;
        let binding = host.agent_binding(device_id).await?.ok_or_else(|| {
            unavailable(&summary, "This device has no running agent-device daemon.")
        })?;
        let (node, entry) = registry.cli.ensure().await?;
        let error = || unavailable(&summary, "Could not write the agent-device launcher.");
        TargetFiles::new(&registry.state_dir, &claim)
            .write(&node, &entry, binding)
            .map_err(|_| error())
    }

    pub(crate) fn remove_agent_launcher(&self, claim: &Session) {
        if let Some(registry) = &self.registry {
            let path = TargetFiles::new(&registry.state_dir, claim).launcher_dir;
            if let Err(error) = std::fs::remove_dir_all(path)
                && error.kind() != io::ErrorKind::NotFound
            {
                tracing::warn!("could not remove agent-device launcher");
            }
        }
    }
}

struct TargetFiles {
    config_dir: PathBuf,
    launcher_dir: PathBuf,
    shim_dir: PathBuf,
    own_session: String,
    host_id: String,
    device_id: String,
    platform: crate::DevicePlatform,
}

impl TargetFiles {
    fn new(state_dir: &Path, claim: &Session) -> Self {
        let own_session = session_key(claim);
        Self {
            config_dir: state_dir.join("device/hosts"),
            launcher_dir: state_dir.join("device/targets").join(&own_session),
            shim_dir: state_dir.join("device/bin"),
            own_session,
            host_id: claim.host_id.clone(),
            device_id: claim.device_id.clone(),
            platform: claim.platform,
        }
    }

    fn write(self, node: &Path, entry: &Path, binding: Binding) -> io::Result<AgentTarget> {
        let key = if binding.per_device {
            stable_key(&json!([self.host_id, self.device_id]).to_string())
        } else {
            stable_key(&self.host_id)
        };
        let config = self.config_dir.join(format!("{key}.json"));
        let shared = binding.shared;
        binding.endpoint.write(
            &config,
            shared.as_ref().map(|shared| shared.state_dir.as_path()),
        )?;
        let session = shared
            .as_ref()
            .map_or(self.own_session, |shared| shared.session.clone());
        let args = vec![
            OsString::from("--config"),
            config.into_os_string(),
            "--session".into(),
            session.clone().into(),
        ];
        let mut bound = args.clone();
        if let Some(id) = &binding.agent_device_id {
            // agent-device names a simulator by its UDID and an Android device by its serial,
            // and refuses a bound session whose device is named the other way.
            let selector = match self.platform {
                crate::DevicePlatform::Ios => "--udid",
                crate::DevicePlatform::Android => "--serial",
            };
            bound.extend([
                "--platform".into(),
                super::cloud::platform_name(self.platform).into(),
                selector.into(),
                id.into(),
            ]);
        }
        write_launcher(&self.shim_dir, node, entry, &[])?;
        let launcher = write_launcher(&self.launcher_dir, node, entry, &bound)?;
        Ok(AgentTarget {
            agent_device_id: binding.agent_device_id,
            session,
            args,
            launcher,
            shim_dir: self.shim_dir,
            install_directory: shared.map(|shared| shared.install_directory),
        })
    }
}

fn write_launcher(dir: &Path, node: &Path, entry: &Path, args: &[OsString]) -> io::Result<PathBuf> {
    let utf8 = |path: &Path| {
        path.to_str()
            .map(str::to_owned)
            .ok_or(io::ErrorKind::InvalidData)
    };
    let node = utf8(node)?;
    let entry = utf8(entry)?;
    let args: Vec<_> = args
        .iter()
        .map(|value| utf8(Path::new(value)))
        .collect::<Result<_, _>>()?;
    let launcher = dir.join("agent-device-launcher.mjs");
    let source = format!(
        "const node = {};\nconst entry = {};\nconst bound = {};\n{}",
        json!(node),
        json!(entry),
        json!(args),
        include_str!("agent/launcher.mjs")
    );
    private_write(&launcher, source.as_bytes())?;
    let launcher = utf8(&launcher)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let path = dir.join("agent-device");
        let quote = |value: &str| format!("'{}'", value.replace('\'', "'\"'\"'"));
        let script = format!(
            "#!/bin/sh\nexport ELECTRON_RUN_AS_NODE=1\nexec {} {} \"$@\"\n",
            quote(&node),
            quote(&launcher)
        );
        private_write(&path, script.as_bytes())?;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700))?;
        Ok(path)
    }
    #[cfg(windows)]
    {
        let path = dir.join("agent-device.cmd");
        let node = node.replace('%', "%%");
        let launcher = launcher.replace('%', "%%");
        let script = format!(
            "@echo off\r\nsetlocal DisableDelayedExpansion\r\nset \"ELECTRON_RUN_AS_NODE=1\"\r\n\"{node}\" \"{launcher}\" %*\r\n"
        );
        private_write(&path, script.as_bytes())?;
        Ok(path)
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[tokio::test]
    async fn bound_launcher_has_private_credentials_and_a_stable_thread_session() {
        let temp = tempfile::Builder::new()
            .prefix("agent's fixture")
            .tempdir()
            .unwrap();
        let claim = Session {
            thread_id: "thread".into(),
            host_id: "local".into(),
            device_id: "emulator-5554".into(),
            platform: crate::DevicePlatform::Android,
            opened_at: String::new(),
        };
        let endpoint = Endpoint::new("http://127.0.0.1:5000", "fake-private-token", false).unwrap();
        let target = TargetFiles::new(temp.path(), &claim)
            .write(
                Path::new("/bin/sh"),
                Path::new("/fake/agent-device.mjs"),
                Binding::host(endpoint, claim.device_id.clone()),
            )
            .unwrap();
        assert_eq!(target.session, session_key(&claim));
        let config = Path::new(&target.args[1]);
        let credentials = std::fs::read_to_string(config).unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(&credentials).unwrap()["daemonAuthToken"],
            "fake-private-token"
        );
        assert_eq!(
            std::fs::metadata(config).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let script = target.launcher.with_file_name("agent-device-launcher.mjs");
        let source = std::fs::read_to_string(&script).unwrap();
        assert!(
            bound_args(&source)
                .unwrap()
                .ends_with(r#""--platform","android","--serial","emulator-5554"]"#)
        );
        assert!(!source.contains("fake-private-token"));
        assert_eq!(
            std::fs::metadata(&target.launcher)
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
        // Exercise the shell wrapper without running a newly written executable fixture.
        std::fs::write(
            &script,
            r#"#!/bin/sh
printf '%s\n' "$0" "$@"
"#,
        )
        .unwrap();
        let result = Processes::new(temp.path())
            .capture(
                OsStr::new("/bin/sh"),
                &[
                    target.launcher.as_os_str(),
                    OsStr::new("argument with spaces"),
                ],
                ProcessLimits {
                    timeout: Duration::from_secs(10),
                    max_output_bytes: 64 * 1024,
                },
            )
            .await
            .unwrap();
        assert_eq!(result.code, 0, "{}", result.stderr);
        assert_eq!(
            result.stdout.lines().collect::<Vec<_>>(),
            [script.to_str().unwrap(), "argument with spaces"]
        );
    }

    /// The launcher's own `const bound = [...]` line, apart from the flags the script refuses.
    fn bound_args(source: &str) -> Option<&str> {
        source
            .lines()
            .find_map(|line| line.strip_prefix("const bound = "))
            .map(|args| args.trim_end_matches(';'))
    }

    /// agent-device refused every command on an Android launcher that named its emulator with
    /// `--udid`, the simulator flag.
    #[test]
    fn a_launcher_names_its_device_the_way_its_platform_does() {
        let temp = tempfile::tempdir().unwrap();
        for (platform, id, expected) in [
            (
                crate::DevicePlatform::Android,
                "emulator-5554",
                r#""--platform","android","--serial","emulator-5554"]"#,
            ),
            (
                crate::DevicePlatform::Ios,
                "SIM-1",
                r#""--platform","ios","--udid","SIM-1"]"#,
            ),
        ] {
            let claim = Session {
                thread_id: "thread".into(),
                host_id: "local".into(),
                device_id: id.into(),
                platform,
                opened_at: String::new(),
            };
            let endpoint =
                Endpoint::new("http://127.0.0.1:5000", "fake-private-token", false).unwrap();
            let target = TargetFiles::new(temp.path(), &claim)
                .write(
                    Path::new("/bin/sh"),
                    Path::new("/fake/agent-device.mjs"),
                    Binding::host(endpoint, id.into()),
                )
                .unwrap();
            let script = target.launcher.with_file_name("agent-device-launcher.mjs");
            let source = std::fs::read_to_string(script).unwrap();
            assert!(bound_args(&source).unwrap().ends_with(expected), "{source}");
        }
    }
}
