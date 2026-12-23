//! Google setup defaults follow the server's startup role, including for saved instances.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};

use crate::common::{
    self, Socket, Streamed, TestResult, call, collect, connect, replay, start_stream,
};

const PATIENCE: Duration = Duration::from_secs(30);
const SAVED: &str = "antigravity";
const NEW: &str = "agy-new";
const EXISTING: &str = "agy-existing";
const MANAGED: &str = "agy-managed";
const NEW_EXISTING: &str = "agy-new-existing";
const NEW_MANAGED: &str = "agy-new-managed";
// The managed profile's name is SHA-256 of its instance id, "antigravity".
const SAVED_PROFILE: &str = "ac0a3dfd6dddb20962cecff6ee5fe65e19d3923be20e52c5ab52ff877f7e4c32";

fn google(config: Value) -> Value {
    json!({"driver": "antigravity", "enabled": true, "config": config})
}

struct Fixture {
    root: PathBuf,
    /// The `agy` on `PATH`.
    agy: PathBuf,
    /// Where the turn's agent wrote the profile it ran with.
    launched_profile: PathBuf,
    /// The Node the server is told of, which starts nothing.
    node: PathBuf,
    home: PathBuf,
    state: PathBuf,
    settings: String,
    managed_profile: PathBuf,
}

impl Fixture {
    fn new(root: &Path) -> common::TestResult<Self> {
        let root = tern_server_files::canonicalize(root)?;
        let home = root.join("home");
        let state = root.join("server/userdata");
        let managed_profile = state.join("providers/antigravity").join(SAVED_PROFILE);
        for name in [
            "bin", "agent", "config", "cache", "data", "runtime", "state",
        ] {
            fs::create_dir(root.join(name))?;
        }
        let script = include_str!("../fixtures/fake-agy-usage.py");
        let agent = tern_server_stand_ins::write(&root.join("agent"), "agy", script)?;
        // Keep Python startup out of the five-second version probe on busy macOS runners.
        let script = format!(
            r#"#!/bin/sh
if [ "$#" -eq 1 ] && [ "$1" = "--version" ]; then
    printf '%s\n' '1.5.30 (fake)'
    exit 0
fi
exec '{}' "$@"
"#,
            agent.display()
        );
        let agy = tern_server_stand_ins::write(&root.join("bin"), "agy", &script)?;
        let node = tern_server_stand_ins::write(&root, "node", "#!/bin/sh\nexit 1\n")?;
        fs::write(
            agent.with_extension("json"),
            r#"{"groups":[{"name":"Gemini Models","buckets":[{"id":"gemini_5h","window":"5 hours","remaining_fraction":0.875}]}]}"#,
        )?;
        let token = home.join(".gemini/antigravity-cli/antigravity-oauth-token");
        fs::create_dir_all(token.parent().ok_or("missing fake token directory")?)?;
        fs::write(
            token,
            r#"{"token":{"refresh_token":"fake"},"id_token_email":"fixture@example.invalid"}"#,
        )?;
        fs::create_dir_all(&managed_profile)?;
        fs::write(managed_profile.join("saved-profile"), "synthetic profile")?;
        let settings = json!({
            "enableProviderUpdateChecks": false,
            "providerInstances": {
                "codex": {"driver": "codex", "enabled": false},
                "claudeAgent": {"driver": "claudeAgent", "enabled": false},
                SAVED: google(json!({})),
                EXISTING: google(json!({"setupMode": "existing"})),
                MANAGED: google(json!({"setupMode": "managed"})),
            }
        })
        .to_string();
        fs::write(state.join("settings.json"), &settings)?;
        Ok(Self {
            root,
            agy,
            launched_profile: agent.with_extension("profile"),
            node,
            home,
            state,
            settings,
            managed_profile,
        })
    }

    async fn start(&self, local: bool) -> common::TestResult<(Child, Socket)> {
        let environment = common::clean_environment(&self.home, &[&self.root.join("bin")])?;
        // Every profile, not only `.zshenv`: on macOS `/etc/zprofile`'s `path_helper` runs after
        // it and puts Homebrew's folder first, where the developer's own agy would answer.
        for (_, path) in environment.iter().filter(|(name, _)| name == "PATH") {
            common::pinned_home(&self.home, &path.to_string_lossy())?;
        }
        let mut command = Command::new(env!("CARGO_BIN_EXE_tern-server"));
        command
            .args(["--listen", "127.0.0.1:0", "--exit-with-stdin", "--own"])
            .arg(self.state.parent().ok_or("missing fake server directory")?)
            .current_dir(&self.root)
            .env_clear()
            .envs(environment)
            .env("XDG_CONFIG_HOME", self.root.join("config"))
            .env("XDG_CACHE_HOME", self.root.join("cache"))
            .env("XDG_DATA_HOME", self.root.join("data"))
            .env("XDG_STATE_HOME", self.root.join("state"))
            .env("XDG_RUNTIME_DIR", self.root.join("runtime"))
            .env("LOCALAPPDATA", self.root.join("data"))
            .env("TMPDIR", &self.root)
            .env("TEMP", &self.root)
            .env("TERN_KEYCHAIN", "off")
            .env("TERN_NODE", &self.node)
            .env("RUST_LOG", "off")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        #[cfg(unix)]
        command.env("SHELL", common::login_shell());
        if local {
            command.args(["--app-session", "--no-dev-session"]);
        }
        let mut child = command.spawn()?;
        let mut stdout =
            BufReader::new(child.stdout.take().ok_or("missing server stdout")?).lines();
        let mut stderr =
            BufReader::new(child.stderr.take().ok_or("missing server stderr")?).lines();
        let token = if local {
            read_prefix(&mut stdout, "tern-server session ").await?
        } else {
            read_prefix(&mut stderr, "TERN_SERVER=")
                .await?
                .split_once(" TERN_TOKEN=")
                .ok_or("missing test session")?
                .1
                .to_owned()
        };
        let address = read_prefix(&mut stdout, "tern-server listening on http://").await?;
        let socket = tokio::time::timeout(PATIENCE, connect(&format!("ws://{address}/ws"), &token))
            .await
            .map_err(|_| "server did not accept connections in time")??;
        Ok((child, socket))
    }
}

async fn read_prefix<R: AsyncBufRead + Unpin>(
    lines: &mut tokio::io::Lines<R>,
    prefix: &str,
) -> common::TestResult<String> {
    tokio::time::timeout(PATIENCE, async {
        while let Some(line) = lines.next_line().await? {
            if let Some(value) = line.strip_prefix(prefix) {
                return Ok(value.to_owned());
            }
        }
        Err(format!("server stopped before {prefix}").into())
    })
    .await
    .map_err(|_| "server startup timed out")?
}

async fn success(socket: &mut Socket, id: u64, method: &str, payload: Value) -> TestResult<Value> {
    let reply = call(socket, id, method, &payload).await?;
    assert_eq!(reply["_tag"], "Success", "{method}: {reply}");
    Ok(reply["value"].clone())
}

async fn save_provider(
    socket: &mut Socket,
    operation: &str,
    id: &str,
    instance: Value,
) -> TestResult<Value> {
    success(socket, 3, "server.updateSettings", json!({
        "providerInstanceMutation": {"operation": operation, "instanceId": id, "instance": instance}
    })).await
}

async fn assert_modes(socket: &mut Socket, local: bool) -> common::TestResult {
    let mut stream = Streamed::default();
    start_stream(socket, 7, "subscribeServerConfig", &json!({})).await?;
    let registered = |items: &[Value]| {
        items.iter().any(|item| {
            let providers = match item["type"].as_str() {
                Some("snapshot") => &item["config"]["providers"],
                _ => &item["payload"]["providers"],
            };
            providers.as_array().is_some_and(|rows| {
                [NEW, NEW_EXISTING, NEW_MANAGED]
                    .into_iter()
                    .all(|id| rows.iter().any(|row| row["instanceId"] == id))
            })
        })
    };
    collect(socket, 7, &mut stream, registered, PATIENCE).await?;
    assert!(
        registered(&stream.items),
        "new Google instance was not published"
    );

    let result = success(socket, 1, "server.refreshProviders", json!({"fresh": true})).await?;
    let providers = result["providers"].as_array().ok_or("missing providers")?;
    for (id, existing) in [
        (SAVED, local),
        (NEW, local),
        (EXISTING, true),
        (MANAGED, false),
        (NEW_EXISTING, true),
        (NEW_MANAGED, false),
    ] {
        let provider = providers
            .iter()
            .find(|row| row["instanceId"] == id)
            .ok_or_else(|| format!("missing provider {id}"))?;
        assert_eq!(provider["installed"], true, "{id}: {provider}");
        assert_eq!(
            provider["setup"]["canAuthenticate"], !existing,
            "{id}: {provider}"
        );
        assert_eq!(
            provider["setup"]["canInstall"], !existing,
            "{id}: {provider}"
        );
        if existing {
            assert_eq!(provider["setupMode"], "existing", "{id}: {provider}");
            assert_eq!(provider["version"], "1.5.30", "{id}: {provider}");
            assert_eq!(provider["auth"]["email"], "fixture@example.invalid");
        } else {
            assert!(provider.get("setupMode").is_none(), "{id}: {provider}");
            assert_eq!(provider["auth"]["status"], "unknown", "{id}: {provider}");
        }
        // A synthetic cancellation is harmless and exercises managed install admission.
        let cancel = call(
            socket,
            2,
            "provider.install.cancel",
            &json!({"instanceId": id, "operationId": "expired-test-operation"}),
        )
        .await?;
        let detail = if existing {
            "uses the existing agy CLI"
        } else {
            "no longer current"
        };
        assert_eq!(cancel["_tag"], "Failure", "{id}: {cancel}");
        assert!(cancel.to_string().contains(detail), "{id}: {cancel}");
    }
    Ok(())
}

#[tokio::test]
async fn desktop_and_standalone_servers_use_their_google_default_for_saved_and_new_instances()
-> TestResult {
    for local in [true, false] {
        let scratch = tempfile::tempdir().unwrap();
        let fixture = Fixture::new(scratch.path()).unwrap();
        let (mut child, mut socket) = fixture.start(local).await?;
        let settings_path = fixture.state.join("settings.json");
        assert_eq!(
            fs::read_to_string(&settings_path).unwrap(),
            fixture.settings
        );

        // Edit the snapshot as the desktop does, by copying the instance and changing its path.
        let mut config = Streamed::default();
        start_stream(&mut socket, 8, "subscribeServerConfig", &json!({})).await?;
        collect(
            &mut socket,
            8,
            &mut config,
            |items| !items.is_empty(),
            PATIENCE,
        )
        .await?;
        let mut edited = config.items[0]["config"]["settings"]["providerInstances"][SAVED].clone();
        assert_eq!(edited["driver"], "antigravity");
        assert!(edited["config"].get("setupMode").is_none());
        edited["config"]["binaryPath"] = json!(fixture.agy);
        let updated = save_provider(&mut socket, "upsert", SAVED, edited).await?;
        assert_eq!(
            updated["providerInstances"][SAVED]["config"]["binaryPath"],
            json!(fixture.agy)
        );

        let updated = save_provider(&mut socket, "create", NEW, google(json!({}))).await?;
        for id in [SAVED, NEW] {
            assert!(
                updated["providerInstances"][id]["config"]
                    .get("setupMode")
                    .is_none()
            );
        }
        let stored: Value = serde_json::from_slice(&fs::read(settings_path).unwrap()).unwrap();
        for id in [SAVED, NEW] {
            assert!(
                stored["providerInstances"][id]["config"]
                    .get("setupMode")
                    .is_none()
            );
        }
        for (id, mode) in [(NEW_EXISTING, "existing"), (NEW_MANAGED, "managed")] {
            let updated = save_provider(
                &mut socket,
                "create",
                id,
                google(json!({"setupMode": mode})),
            )
            .await?;
            assert_eq!(
                updated["providerInstances"][id]["config"]["setupMode"],
                mode
            );
        }
        assert_modes(&mut socket, local).await?;

        // Only the standalone server needs a managed sign-in to start the saved instance.
        if !local {
            let acp = fixture.managed_profile.join("antigravity-acp");
            fs::create_dir_all(&acp)?;
            fs::write(
                acp.join("antigravity-oauth-token"),
                r#"{"token":{"refresh_token":"managed-fake"},"id_token_email":"managed@example.invalid"}"#,
            )?;
        }

        success(
            &mut socket,
            4,
            "projects.mutate",
            json!({
                "type": "project.create", "commandId": "p", "projectId": "p-main",
                "title": "Google fixture", "workspaceRoot": fixture.root,
            }),
        )
        .await?;
        let mut thread = replay::create_thread("t-google-mode", "default");
        thread["modelSelection"] = json!({"instanceId": SAVED, "model": "gemini-flash"});
        success(&mut socket, 5, "orchestration.dispatchCommand", thread).await?;
        success(
            &mut socket,
            6,
            "orchestration.dispatchCommand",
            replay::message("t-google-mode", 0),
        )
        .await?;
        tokio::time::timeout(
            PATIENCE,
            replay::settle(&fixture.state.join("statev2.sqlite"), "t-google-mode", 1),
        )
        .await
        .expect("the fake turn settles");
        let launched_profile = fs::read_to_string(&fixture.launched_profile).unwrap();
        let expected = if local {
            fixture.home.join(".gemini")
        } else {
            fixture.managed_profile.clone()
        };
        assert_eq!(Path::new(&launched_profile), expected);
        if !local {
            let result = success(
                &mut socket,
                9,
                "server.refreshProviders",
                json!({"fresh": true}),
            )
            .await?;
            let saved = result["providers"]
                .as_array()
                .and_then(|rows| rows.iter().find(|row| row["instanceId"] == SAVED))
                .ok_or("missing saved Google instance")?;
            assert_eq!(saved["auth"]["status"], "authenticated");
        }
        assert_eq!(
            fs::read_to_string(fixture.managed_profile.join("saved-profile")).unwrap(),
            "synthetic profile"
        );
        drop(socket);
        drop(child.stdin.take());
        assert!(
            tokio::time::timeout(PATIENCE, child.wait())
                .await
                .unwrap()
                .unwrap()
                .success()
        );
    }
    Ok(())
}
