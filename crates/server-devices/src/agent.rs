use std::{
    ffi::{OsStr, OsString},
    io,
    path::{Path, PathBuf},
    time::Duration,
};

use aws_lc_rs::digest::{SHA256, digest};
use hyper::{HeaderMap, Method, StatusCode};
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
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let launcher = utf8(&launcher)?;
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
        let node = node_for_command_file(dir, &node)?;
        // Only inside a call is `%~dp0` the file's folder when `cmd` found the file on `PATH`.
        let script = [
            "@echo off",
            "setlocal DisableDelayedExpansion",
            r#"set "ELECTRON_RUN_AS_NODE=1""#,
            "call :folder",
            &format!(r#""{node}" "%TERN_LAUNCHER_FOLDER%agent-device-launcher.mjs" %*"#),
            "exit /b %errorlevel%",
            ":folder",
            r#"set "TERN_LAUNCHER_FOLDER=%~dp0""#,
            "exit /b",
            "",
        ]
        .join("\r\n");
        private_write(&path, script.as_bytes())?;
        Ok(path)
    }
}

/// What the command file at `dir` starts Node by.
///
/// `cmd` reads a command file in the code page of its console, which is seldom UTF-8, and would
/// misread a path with letters outside ASCII, such as in a user's name. So such a Node is reached
/// through a link beside the file. The console's code page stays as it is: other programs in the
/// console, such as a second launcher, use it at the same time.
#[cfg(windows)]
fn node_for_command_file(dir: &Path, node: &str) -> io::Result<String> {
    use tern_server_paths::links;

    if node.is_ascii() {
        return Ok(node.replace('%', "%%"));
    }
    let node = Path::new(node);
    let (Some(folder), Some(name)) = (node.parent(), node.file_name()) else {
        return Err(io::ErrorKind::InvalidInput.into());
    };
    let link = dir.join("node");
    if !links::leads_to(&link, folder)? {
        match links::remove(&link) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
            _ => links::make_folder(folder, &link)?,
        }
    }
    Ok(format!(
        r"%TERN_LAUNCHER_FOLDER%node\{}",
        name.to_string_lossy().replace('%', "%%")
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn claim(platform: crate::DevicePlatform, id: &str) -> Session {
        Session {
            thread_id: "thread".into(),
            host_id: "local".into(),
            device_id: id.into(),
            platform,
            opened_at: String::new(),
        }
    }

    fn write(state_dir: &Path, node: &Path, claim: &Session) -> AgentTarget {
        let endpoint = Endpoint::new("http://127.0.0.1:5000", "fake-private-token", false).unwrap();
        TargetFiles::new(state_dir, claim)
            .write(
                node,
                Path::new("/fake/agent-device.mjs"),
                Binding::host(endpoint, claim.device_id.clone()),
            )
            .unwrap()
    }

    #[tokio::test]
    async fn a_bound_launcher_holds_no_token_and_passes_its_arguments_on() {
        // What a shell could take for its own, and letters outside ASCII, as in a user's name.
        let temp = tempfile::Builder::new()
            .prefix("agent's 50% 기기 ")
            .tempdir()
            .unwrap();
        let claim = claim(crate::DevicePlatform::Android, "emulator-5554");
        let python = tern_server_stand_ins::python().unwrap();
        let bin = temp.path().join("노드 50%");
        tern_server_paths::testing::link(python.parent().unwrap(), &bin).unwrap();
        let node = bin.join(python.file_name().unwrap());
        let target = write(temp.path(), &node, &claim);
        assert_eq!(target.session, session_key(&claim));
        let credentials = std::fs::read_to_string(&target.args[1]).unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(&credentials).unwrap()["daemonAuthToken"],
            "fake-private-token"
        );
        let script = target.launcher.with_file_name("agent-device-launcher.mjs");
        let source = std::fs::read_to_string(&script).unwrap();
        assert!(!source.contains("fake-private-token"));

        // The launcher starts what is in the script's place with the Python in Node's.
        std::fs::write(
            &script,
            "import sys\nsys.stdout.reconfigure(encoding='utf-8')\nprint(*sys.argv, sep='\\n')\n",
        )
        .unwrap();
        let limits = ProcessLimits {
            timeout: crate::PATIENCE,
            max_output_bytes: 64 * 1024,
        };
        let result = Processes::new(temp.path())
            .capture(
                target.launcher.as_os_str(),
                &[OsStr::new("argument with spaces")],
                limits,
            )
            .await
            .unwrap();
        assert_eq!(result.code, 0, "{}", result.stderr);
        // As paths: Windows takes both separators.
        assert_eq!(
            result.stdout.lines().map(Path::new).collect::<Vec<_>>(),
            [&*script, Path::new("argument with spaces")]
        );

        // What a launcher links to stays when it goes.
        write(temp.path(), &python, &claim);
        write(temp.path(), &node, &claim);
        prune_launchers(temp.path());
        assert!(!target.launcher.exists());
        assert!(node.is_file());
    }

    // Not on Windows: a file has no mode there.
    #[cfg(unix)]
    #[test]
    fn a_launcher_and_its_credentials_are_the_users_alone() {
        use std::os::unix::fs::PermissionsExt;

        let temp = tempfile::tempdir().unwrap();
        let claim = claim(crate::DevicePlatform::Android, "emulator-5554");
        let target = write(temp.path(), Path::new("/bin/sh"), &claim);
        let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(Path::new(&target.args[1])), 0o600);
        assert_eq!(mode(&target.launcher), 0o700);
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
            let target = write(temp.path(), Path::new("/bin/sh"), &claim(platform, id));
            let script = target.launcher.with_file_name("agent-device-launcher.mjs");
            let source = std::fs::read_to_string(script).unwrap();
            assert!(bound_args(&source).unwrap().ends_with(expected), "{source}");
        }
    }
}
