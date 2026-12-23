//! Server-owned Codex homes. Never consult the Direct launch configuration.
use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak};
use std::time::Duration;

use serde_json::{Value, json};
use tern_server_store::settings::{CodexShadowHome, Settings};
use tokio::process::Command;
use tokio::time::timeout;

use super::probe::{self, ProbeSnapshot, RateLimits};
use super::status::Outcome;
use crate::installation::ShadowRuntime;
use crate::methods::{Capabilities, ClientInfo, Initialize, Initialized};
use crate::{Client, Incoming, Session};

const DEADLINE: Duration = Duration::from_secs(20);
const VERSION: &str = "0.166.0";
pub(crate) const FAILED: &str =
    "Cannot verify this Codex account. Check its installation and sign in on the server.";

pub(crate) fn reserved(id: &str) -> bool {
    id.strip_prefix("codex_shadow_").is_some_and(|suffix| {
        suffix.len() == 36
            && suffix.as_bytes()[14] == b'4'
            && matches!(suffix.as_bytes()[19], b'8' | b'9' | b'a' | b'b')
            && suffix.bytes().enumerate().all(|(index, b)| {
                if matches!(index, 8 | 13 | 18 | 23) {
                    b == b'-'
                } else {
                    b.is_ascii_digit() || matches!(b, b'a'..=b'f')
                }
            })
    })
}

/// What a Codex keeps of the server's environment, and the programs it finds:
/// those only an administrator installs, so none that an agent put on PATH.
#[cfg(unix)]
mod platform {
    pub(super) const KEPT: &[&str] = &[
        "HOME",
        "DBUS_SESSION_BUS_ADDRESS",
        "XDG_RUNTIME_DIR",
        "LANG",
        "TERM",
    ];

    pub(super) fn path() -> &'static str {
        "/usr/bin:/bin"
    }
}

#[cfg(windows)]
mod platform {
    use std::ffi::OsString;
    use std::path::PathBuf;

    pub(super) const KEPT: &[&str] = &[
        // Programs, Codex among them, do not start or find their own folders without these.
        "SystemRoot",
        "SystemDrive",
        "ComSpec",
        "PATHEXT",
        "ProgramData",
        "ProgramFiles",
        "USERPROFILE",
        "APPDATA",
        "LOCALAPPDATA",
        "TEMP",
        "TMP",
    ];

    /// Windows' own, and Git and PowerShell where their installers put them for every user.
    pub(super) fn path() -> OsString {
        let root = |variable, usual: &str| {
            PathBuf::from(std::env::var_os(variable).unwrap_or_else(|| usual.into()))
        };
        let windows = root("SystemRoot", r"C:\Windows");
        let programs = root("ProgramFiles", r"C:\Program Files");
        let folders = [
            windows.join("System32"),
            windows.join(r"System32\WindowsPowerShell\v1.0"),
            windows.clone(),
            programs.join(r"Git\cmd"),
            programs.join(r"PowerShell\7"),
        ];
        // It fails only for a folder with a quote in its name, which Windows allows none.
        std::env::join_paths(folders).unwrap_or_default()
    }
}

pub(crate) struct Source {
    pub base: PathBuf,
    pub settings: Weak<Settings>,
    #[cfg(test)]
    pub fixture: Option<Arc<ShadowRuntime>>,
}

pub(crate) struct Lease {
    home: CodexShadowHome,
    runtime: Arc<ShadowRuntime>,
    owner: Option<Weak<Settings>>,
}

impl Source {
    pub async fn acquire(&self, id: &str) -> Result<Arc<Lease>, ()> {
        let settings = self.settings.upgrade().ok_or(())?;
        let home = settings.open_codex_shadow_home(id).map_err(|_| ())?;
        let load = async {
            ShadowRuntime::acquire(&self.base)
                .await
                .map(Arc::new)
                .map_err(|_| ())
        };
        #[cfg(test)]
        let runtime = match &self.fixture {
            Some(runtime) => runtime.clone(),
            None => load.await?,
        };
        #[cfg(not(test))]
        let runtime = load.await?;
        Ok(Arc::new(Lease {
            home,
            runtime,
            owner: Some(self.settings.clone()),
        }))
    }
}

pub(crate) struct Binding {
    pub lease: Weak<Lease>,
    pub home: PathBuf,
}

impl Lease {
    pub(crate) fn binding(self: &Arc<Self>) -> Binding {
        Binding {
            lease: Arc::downgrade(self),
            home: self.home.path().to_owned(),
        }
    }

    fn command(&self) -> Result<Command, ()> {
        self.home.revalidate().map_err(|_| ())?;
        let mut command = Command::new(self.runtime.command().map_err(|_| ())?);
        let home = self.home.path();
        command
            .env_clear()
            .current_dir(home)
            .env("CODEX_HOME", home)
            .env("PATH", platform::path());
        // Keep OS policy and access to the user's credential service. Codex scopes
        // the keyring entry by canonical CODEX_HOME.
        for key in platform::KEPT {
            if let Some(value) = std::env::var_os(key) {
                command.env(key, value);
            }
        }
        Ok(command)
    }

    pub(crate) async fn open(
        self: &Arc<Self>,
        version: &str,
    ) -> Result<(Session, Initialized, Incoming), ()> {
        let mut command = self.command()?;
        command.arg("app-server");
        let opened = timeout(
            DEADLINE,
            Session::open_with_guard(
                command,
                Some(Box::new(self.clone())),
                Initialize {
                    client_info: ClientInfo {
                        name: "tern".into(),
                        title: "tern".into(),
                        version: version.into(),
                    },
                    capabilities: Capabilities {
                        experimental_api: true,
                        opt_out_notification_methods: Vec::new(),
                    },
                },
            ),
        )
        .await
        .map_err(|_| ())?
        .map_err(|_| ())?;
        let home = tern_server_paths::plain(opened.1.codex_home.clone().into());
        if home != self.home.path()
            || crate::adapter::handshake_version(&opened.1.user_agent).as_deref() != Some(VERSION)
        {
            return Err(());
        }
        self.runtime.command().map_err(|_| ())?;
        self.home.revalidate().map_err(|_| ())?;
        Ok(opened)
    }

    pub(crate) async fn verify(&self, client: &Client, turn: bool) -> Result<(Value, Value), ()> {
        timeout(DEADLINE, async {
            self.home.revalidate().map_err(|_| ())?;
            let read = || client.request("account/read", json!({"refreshToken":false}));
            let first = read().await.map_err(|_| ())?;
            let limits = client
                .request("account/rateLimits/read", Value::Null)
                .await
                .map_err(|_| ())?;
            let last = read().await.map_err(|_| ())?;
            if self
                .owner
                .as_ref()
                .is_some_and(|owner| owner.upgrade().is_none())
            {
                return Err(());
            }
            self.runtime.command().map_err(|_| ())?;
            let (email, workspace) = identity(&first, &limits, &last, turn)?;
            self.home
                .confirm_account(email, workspace)
                .map_err(|_| ())?;
            Ok((last, limits))
        })
        .await
        .map_err(|_| ())?
    }

    pub(crate) async fn inspect(self: &Arc<Self>, models: bool) -> Result<ProbeSnapshot, ()> {
        let (session, _, mut incoming) = self.open(env!("CARGO_PKG_VERSION")).await?;
        tokio::spawn(async move { while incoming.recv().await.is_some() {} });
        let client = session.client();
        let (account, limits) = self.verify(client, false).await?;
        let models = if models {
            Some(
                timeout(DEADLINE, probe::list_models(client))
                    .await
                    .map_err(|_| ())?
                    .map_err(|_| ())?,
            )
        } else {
            None
        };
        self.home.revalidate().map_err(|_| ())?;
        if self
            .owner
            .as_ref()
            .is_some_and(|owner| owner.upgrade().is_none())
        {
            return Err(());
        }
        Ok(ProbeSnapshot {
            account,
            models,
            version: Some(VERSION.into()),
            native_usage: true,
            rate_limits: Some(RateLimits::Read(limits)),
            ..Default::default()
        })
    }
}

fn identity<'a>(
    first: &'a Value,
    limits: &'a Value,
    last: &Value,
    turn: bool,
) -> Result<(&'a str, &'a str), ()> {
    let account = &first["account"];
    if account["type"] != "chatgpt" || account != &last["account"] {
        return Err(());
    }
    // In the pinned app-server the field is present only for a usage
    // response matching both authenticated user and workspace.
    let allowed = limits["ordinaryUsageAllowed"].as_bool().ok_or(())?;
    if turn && !allowed {
        return Err(());
    }
    let email = account["email"].as_str().ok_or(())?;
    let workspace = limits["accountId"].as_str().ok_or(())?;
    if email.trim().is_empty() || workspace.trim().is_empty() {
        return Err(());
    }
    Ok((email, workspace))
}

/// Check a registered instance, without falling back to the default CLI.
pub async fn check(base: &Path, settings: Weak<Settings>, id: &str) -> Outcome {
    let source = Source {
        base: base.into(),
        settings,
        #[cfg(test)]
        fixture: None,
    };
    let result = async { source.acquire(id).await?.inspect(true).await }.await;
    match result {
        Ok(snapshot) => Outcome::Answered(Box::new(snapshot)),
        Err(()) => Outcome::Failed {
            message: FAILED.into(),
            version: None,
        },
    }
}

/// Run only from the server operator's terminal. Device prompts stay on its TTY.
pub async fn login(base: &Path, id: &str) -> Result<(), &'static str> {
    if !std::io::stdin().is_terminal()
        || !std::io::stdout().is_terminal()
        || !std::io::stderr().is_terminal()
    {
        return Err("Codex login requires a server terminal.");
    }
    let home = CodexShadowHome::prepare_for_login(base, id).map_err(|_| FAILED)?;
    let runtime = ShadowRuntime::acquire(base).await.map_err(|_| FAILED)?;
    let lease = Arc::new(Lease {
        home,
        runtime: Arc::new(runtime),
        owner: None,
    });
    run_login(lease).await
}

async fn run_login(lease: Arc<Lease>) -> Result<(), &'static str> {
    let mut command = lease.command().map_err(|_| FAILED)?;
    let mut child =
        tern_server_process::spawn(command.args(["login", "--device-auth"])).map_err(|_| FAILED)?;
    match timeout(Duration::from_secs(900), child.wait()).await {
        Ok(Ok(status)) if status.success() => (),
        _ => {
            let _ = child.kill().await;
            return Err(FAILED);
        }
    }
    lease.runtime.command().map_err(|_| FAILED)?;
    let result = lease.inspect(false).await;
    // Wait for the app-server guard to be released before the helper runtime exits.
    timeout(DEADLINE, async {
        while Arc::strong_count(&lease) > 1 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .map_err(|_| FAILED)?;
    result.map(|_| ()).map_err(|_| FAILED)
}

#[cfg(test)]
pub(crate) async fn fake_login(
    home: CodexShadowHome,
    runtime: Arc<ShadowRuntime>,
) -> Result<(), &'static str> {
    run_login(Arc::new(Lease {
        home,
        runtime,
        owner: None,
    }))
    .await
}

#[test]
fn shadow_requires_matched_usage_and_stable_chatgpt_identity() {
    let a = json!({"account":{"type":"chatgpt","email":"a@example.test"}});
    let b = json!({"account":{"type":"chatgpt","email":"b@example.test"}});
    let ok = json!({"accountId":"A","ordinaryUsageAllowed":true});
    assert!(identity(&a, &ok, &b, true).is_err());
    for bad in [
        json!({"accountId":"A"}),
        json!({"ordinaryUsageAllowed":true}),
        json!({"accountId":"A","ordinaryUsageAllowed":null}),
    ] {
        assert!(identity(&a, &bad, &a, false).is_err());
    }
    let restricted = json!({"accountId":"A","ordinaryUsageAllowed":false});
    assert!(identity(&a, &restricted, &a, false).is_ok());
    assert!(identity(&a, &restricted, &a, true).is_err());
}
