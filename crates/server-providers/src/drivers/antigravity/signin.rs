//! A managed instance's sign-in and sign-out (upstream's `AntigravityAuth.ts`, with the code
//! sign-in of `AntigravityDriver.ts`), as the registry's [`Authenticator`].
//!
//! A Google account signs in through `agy acp --login`: agy prints a Google link, the person
//! pastes back the code the Antigravity page shows, and agy stores the sign-in in the profile.
//! Then a throwaway session proves it and lists the models. Other methods go straight to that
//! session, which authenticates with the configured credentials; a link it prints instead goes
//! to the person as a browser step.

use std::io::ErrorKind;
use std::process::Stdio;
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use tern_server_acp_antigravity::auth::{
    AuthorizationUrl, AuthorizationUrlSink, RedirectKind, antigravity_callback_url,
    antigravity_login_response, parse_authorization_url,
};
use tern_server_acp_core::rpc::AcpError;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::sync::oneshot;

use super::catalog::{disposable, publish};
use super::identity::{self, Account, EmptyProfile};
use super::sessions::Failure;
use super::settings::GOOGLE_TOKEN_FILES;
use super::{Core, lock};
use crate::auth::flow::{Complete, FlowTexts, Respond};
use crate::auth::{Authenticator, FlowContext, SetupError};

const NO_RESPONSE_HINT: Duration = Duration::from_secs(30);
const STARTUP_HINT: Duration = Duration::from_secs(90);
const LOGOUT_TIMEOUT: Duration = Duration::from_secs(90);
const NOT_STARTED: &str = "Antigravity has not started after 90 seconds. Its runtime may be stuck starting on this machine.";
const NOT_RESPONDING: &str =
    "Antigravity did not respond. Its runtime may not run on this machine.";
const NO_RESPONSE: &str = "Antigravity has not reached Google after 30 seconds. Check this machine's network connection. Broken IPv6 is a common cause.";
const UNREACHABLE: &str = "Antigravity could not reach Google. Check this machine's network connection, then start sign-in again.";
const EXPIRED: &str = "Google sign-in expired. Start sign-in again.";
const LOGOUT_FAILED: &str = "Antigravity sign-out failed. Try again.";
const GOOGLE_LOGOUT_UNVERIFIED: &str =
    "Antigravity could not confirm Google sign-out. Try again or update the provider.";
const CODE_LINK_PREFIX: &str = "https://accounts.google.com/";
const FORWARD_TIMEOUT: Duration = Duration::from_secs(10);
const FORWARDING_FAILED: &str = "Could not deliver the sign-in response. Start sign-in again.";

/// The registry's side of a managed instance's sign-in.
pub(crate) struct SignIn {
    pub core: Weak<Core>,
    pub method: String,
    pub label: &'static str,
    pub uses_browser: bool,
}

impl SignIn {
    fn core(&self, operation: &str) -> Result<Arc<Core>, SetupError> {
        self.core.upgrade().ok_or_else(|| {
            SetupError::new(
                "",
                operation,
                "This provider instance is no longer available.",
            )
        })
    }
}

impl Authenticator for SignIn {
    fn methods(&self) -> BoxFuture<'static, Result<Vec<Value>, SetupError>> {
        let method = json!({ "id": self.method, "name": self.label });
        Box::pin(async move { Ok(vec![method]) })
    }

    fn default_method(&self) -> Option<String> {
        Some(self.method.clone())
    }

    fn texts(&self) -> FlowTexts {
        FlowTexts {
            starting: if self.uses_browser {
                "Starting Google sign-in."
            } else {
                "Checking credentials."
            },
            busy: "Antigravity setup is already in progress.",
            succeeded: if self.uses_browser {
                "Signed in with Google."
            } else {
                "Connected to Antigravity."
            },
            cancelled: "Google sign-in was cancelled.",
            expired: EXPIRED,
            stopping: "Antigravity setup is already stopping.",
            logout_failed: LOGOUT_FAILED,
        }
    }

    fn authenticate(
        &self,
        _method: String,
        flow: FlowContext,
    ) -> BoxFuture<'static, Result<(), SetupError>> {
        let (core, uses_browser) = (self.core("start"), self.uses_browser);
        Box::pin(async move {
            let core = core?;
            let run = Arc::new(Run {
                flow,
                instance_id: core.id.clone(),
                state: Mutex::default(),
            });
            let (undelivered, failed) = oneshot::channel();
            lock(&run.state).undelivered = Some(undelivered);
            let deadline = run.flow.expires_at - jiff::Timestamp::now().as_millisecond();
            let deadline = Duration::from_millis(u64::try_from(deadline).unwrap_or(0));
            // A pasted redirect agy never received leaves nothing to wait for.
            let signing_in = async {
                tokio::select! {
                    signed_in = sign_in(&core, &run) => signed_in,
                    Ok(()) = failed => Err(Failure::setup("complete", FORWARDING_FAILED)),
                }
            };
            match tokio::time::timeout(deadline, signing_in).await {
                Ok(Ok(())) => Ok(()),
                Ok(Err(failure)) => Err(run.error(failure, uses_browser)),
                Err(_) => {
                    let state = lock(&run.state);
                    let detail = if !state.starting {
                        EXPIRED
                    } else if state.initialized {
                        UNREACHABLE
                    } else {
                        NOT_RESPONDING
                    };
                    Err(SetupError::new(&run.instance_id, "start", detail))
                }
            }
        })
    }

    fn logout(&self) -> BoxFuture<'static, Result<Option<String>, SetupError>> {
        let core = self.core("logout");
        Box::pin(async move {
            let core = core?;
            match tokio::time::timeout(LOGOUT_TIMEOUT, async {
                let _complete = core.shared.google_logins.complete.lock().await;
                logout(&core, None).await
            })
            .await
            {
                Ok(Ok(())) => Ok(Some("Signed out of Google.".to_owned())),
                Ok(Err(Failure::Setup { operation, detail })) => {
                    Err(SetupError::new(&core.id, &operation, &detail))
                }
                Ok(Err(_)) => Err(SetupError::new(&core.id, "logout", LOGOUT_FAILED)),
                Err(_) => Err(SetupError::new(
                    &core.id,
                    "logout",
                    "Antigravity sign-out timed out.",
                )),
            }
        })
    }

    fn is_logout_prompt(&self, text: &str, has_attachments: bool) -> bool {
        !has_attachments && text.trim() == "/logout"
    }
}

/// One sign-in's progress.
struct Run {
    flow: FlowContext,
    instance_id: String,
    state: Mutex<RunState>,
}

struct RunState {
    /// No link has come yet.
    starting: bool,
    /// The runtime answered `initialize`.
    initialized: bool,
    pending: Option<AuthorizationUrl>,
    /// The code sign-in's stdin, until the person's answer goes to it.
    submit: Option<oneshot::Sender<String>>,
    sent: bool,
    /// Fails the sign-in when a pasted redirect could not reach agy.
    undelivered: Option<oneshot::Sender<()>>,
}

impl Default for RunState {
    fn default() -> Self {
        Self {
            starting: true,
            initialized: false,
            pending: None,
            submit: None,
            sent: false,
            undelivered: None,
        }
    }
}

impl Run {
    fn error(&self, failure: Failure, uses_browser: bool) -> SetupError {
        let operation = match &failure {
            Failure::Setup { operation, .. } => operation.clone(),
            _ => "start".to_owned(),
        };
        SetupError::new(
            &self.instance_id,
            &operation,
            &failure_detail(&failure, uses_browser),
        )
    }

    /// `receiveAuthorizationUrl`: the first link shows as the step to take; the same one again is
    /// ignored and another one fails the sign-in.
    fn receive(self: &Arc<Self>, url: &str, kind: RedirectKind) -> Result<(), AcpError> {
        let parsed = parse_authorization_url(url, kind)?;
        let mut state = lock(&self.state);
        if let Some(pending) = &state.pending {
            if pending.authorization_url == parsed.authorization_url {
                return Ok(());
            }
            return Err(AcpError::transport(
                "Antigravity started more than one Google sign-in request.",
            ));
        }
        state.pending = Some(parsed.clone());
        state.starting = false;
        drop(state);
        let id = self.flow.flow_id.clone();
        let link = parsed.authorization_url.as_str();
        match kind {
            RedirectKind::Loopback => self.flow.wait_for_redirect(
                json!({
                    "type": "browser", "id": id, "url": link,
                    "requiresConsent": false, "acceptsCallback": true,
                }),
                Some(link),
                self.redirect_answer(),
                "Open the Google sign-in link. If you are remote, paste the redirect URL here.",
            ),
            RedirectKind::Code => self.flow.wait(
                json!({
                    "type": "credentials", "id": id,
                    "fields": [{ "name": "code", "label": "Code from the Antigravity page", "secret": false }],
                }),
                Some(link),
                Some(self.code_answer()),
                "Open the Google sign-in link, then paste the code from the Antigravity page here.",
            ),
        }
        Ok(())
    }

    /// `respond`: the code the person pasted, sent once to `agy acp --login`.
    fn code_answer(self: &Arc<Self>) -> Respond {
        let run = Arc::downgrade(self);
        Arc::new(move |response: Value| {
            let run = run.clone();
            Box::pin(async move {
                let Some(run) = run.upgrade() else {
                    return Ok(());
                };
                let refuse = |detail: &str| SetupError::new(&run.instance_id, "respond", detail);
                let mut state = lock(&run.state);
                if state.sent {
                    return Err(refuse(
                        "The sign-in response was already sent. Wait for Google to finish.",
                    ));
                }
                let (Some(pending), true) = (&state.pending, state.submit.is_some()) else {
                    return Err(refuse(
                        "Wait for the Google sign-in link before you send a code.",
                    ));
                };
                let code = response["values"]["code"].as_str().unwrap_or_default();
                let Some(answer) = antigravity_login_response(pending, code) else {
                    return Err(refuse(
                        "Paste the code from the Antigravity page, or that page's full URL.",
                    ));
                };
                state.sent = true;
                if let Some(submit) = state.submit.take() {
                    let _ = submit.send(answer);
                }
                drop(state);
                run.flow
                    .verifying_with("Waiting for Google to finish sign-in.");
                Ok(())
            })
        })
    }

    /// `complete`: the redirect the person pasted from a browser that could not reach agy's own
    /// callback, checked and delivered to it once.
    fn redirect_answer(self: &Arc<Self>) -> Complete {
        let run = Arc::downgrade(self);
        Arc::new(move |url: String| {
            let run = run.clone();
            Box::pin(async move {
                let Some(run) = run.upgrade() else {
                    return Ok(());
                };
                let refuse = |detail: &str| SetupError::new(&run.instance_id, "complete", detail);
                let callback = {
                    let mut state = lock(&run.state);
                    if state.sent {
                        return Err(refuse(
                            "The sign-in response was already sent. Wait for Google to finish.",
                        ));
                    }
                    let Some(pending) = &state.pending else {
                        return Err(refuse(
                            "Wait for the Google sign-in link before you send a redirect URL.",
                        ));
                    };
                    let callback = antigravity_callback_url(pending, &url).map_err(refuse)?;
                    state.sent = true;
                    callback
                };
                run.flow
                    .verifying_with("Waiting for Google to finish sign-in.");
                if deliver(&callback).await {
                    return Ok(());
                }
                if let Some(undelivered) = lock(&run.state).undelivered.take() {
                    let _ = undelivered.send(());
                }
                Err(refuse(FORWARDING_FAILED))
            })
        })
    }

    fn sink(self: &Arc<Self>) -> AuthorizationUrlSink {
        let run = Arc::downgrade(self);
        Arc::new(move |url: &str| match run.upgrade() {
            Some(run) => run.receive(url, RedirectKind::Loopback),
            None => Ok(()),
        })
    }

    /// Shows `message` after `delay`, while no link has come.
    fn hint(self: &Arc<Self>, delay: Duration, message: &'static str) -> AbortOnDrop {
        let run = Arc::downgrade(self);
        AbortOnDrop(
            tokio::spawn(async move {
                tokio::time::sleep(delay).await;
                if let Some(run) = run.upgrade()
                    && lock(&run.state).starting
                {
                    run.flow.starting_hint(message);
                }
            })
            .abort_handle(),
        )
    }
}

/// `forwardAntigravityCallback`: the pasted redirect, sent to agy's callback on this computer as
/// the browser would have; whether agy took it.
async fn deliver(callback: &url::Url) -> bool {
    let request = async {
        let port = callback.port()?;
        let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .ok()?;
        let target = match callback.query() {
            Some(query) => format!("{}?{query}", callback.path()),
            None => callback.path().to_owned(),
        };
        let request =
            format!("GET {target} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n");
        stream.write_all(request.as_bytes()).await.ok()?;
        let mut response = BufReader::new(stream);
        let mut status = String::new();
        response.read_line(&mut status).await.ok()?;
        let code: u16 = status.split_whitespace().nth(1)?.parse().ok()?;
        // As upstream, the answer counts once it has ended.
        let _ = response.read_to_end(&mut Vec::new()).await;
        Some((200..300).contains(&code))
    };
    matches!(
        tokio::time::timeout(FORWARD_TIMEOUT, request).await,
        Ok(Some(true))
    )
}

struct AbortOnDrop(tokio::task::AbortHandle);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

// The registry can retire an instance while its sessions stop or agy starts.
// A replacement with the same id shares the directory, but not the old request.
fn ensure_current(core: &Arc<Core>, operation: &str) -> Result<(), Failure> {
    if core
        .shared
        .core(&core.id)
        .is_some_and(|live| Arc::ptr_eq(&live, core))
    {
        Ok(())
    } else {
        Err(Failure::setup(
            operation,
            "This provider instance is no longer available.",
        ))
    }
}

/// `runSignIn`, after the sessions stopped: the code sign-in when it applies, then a throwaway
/// session that proves the sign-in and lists the models.
async fn sign_in(core: &Arc<Core>, run: &Arc<Run>) -> Result<(), Failure> {
    let google = core.settings.managed_google();
    let pending = if google {
        let _complete = core.shared.google_logins.complete.lock().await;
        ensure_current(core, "start")?;
        Some(core.shared.google_logins.begin(core)?)
    } else {
        None
    };
    let fresh = if google {
        code_login(core, run).await?
    } else {
        None
    };
    let sink = (!google).then(|| run.sink());
    let mut runtime = disposable(core, sink).await?;
    let result = async {
        let startup = run.hint(STARTUP_HINT, NOT_STARTED);
        runtime.runtime.initialize().await.map_err(Failure::Acp)?;
        lock(&run.state).initialized = true;
        drop(startup);
        let _no_response = run.hint(NO_RESPONSE_HINT, NO_RESPONSE);
        let started = runtime.start().await?;
        {
            let mut state = lock(&run.state);
            state.pending = None;
            state.starting = false;
        }
        run.flow
            .verifying_with("Checking Antigravity access and models.");
        Ok(started)
    }
    .await;
    let started = match result {
        Ok(started) => started,
        Err(error) => {
            runtime.close().await;
            return Err(error);
        }
    };
    if google {
        let _complete = core.shared.google_logins.complete.lock().await;
        ensure_current(core, "start")?;
        let Some(current) = identity::account(core) else {
            runtime.close().await;
            return Err(Failure::setup(
                "start",
                "Antigravity did not report a single Google account email. The profile was kept. Check this instance and sign in again.",
            ));
        };
        if let Some(existing) = core.shared.google_logins.duplicate(core, &current) {
            runtime.close().await;
            let other = &existing.core;
            let name = other
                .display_name
                .as_ref()
                .map_or_else(|| other.id.clone(), |name| format!("{name} ({})", other.id));
            let duplicate = format!("This Google account is already connected to {name}.");
            let cleaned = if existing.settled && fresh.as_ref() == Some(&current) {
                let guard = Duplicate {
                    current: &current,
                    previous: &existing,
                };
                matches!(
                    tokio::time::timeout(LOGOUT_TIMEOUT, logout(core, Some(guard))).await,
                    Ok(Ok(()))
                )
            } else {
                false
            };
            let detail = if cleaned {
                format!("{duplicate} The new sign-in was signed out. Use the existing instance.")
            } else {
                format!(
                    "{duplicate} Antigravity could not safely confirm sign-out of this instance. Check this instance before trying again."
                )
            };
            return Err(Failure::setup("start", detail));
        }
        if runtime.google_account.as_ref() != Some(&current) {
            runtime.close().await;
            return Err(Failure::setup(
                "start",
                "The Google profile changed during verification. Check this instance and sign in again.",
            ));
        }
        // Make this verified sign-in visible to the next completion before releasing the guard.
        drop(pending);
    }
    publish(core, &mut runtime, &started, None).await;
    runtime.close().await;
    Ok(())
}

/// `codeLogin`: `agy acp --login` on the profile, without a display so it prints the link
/// instead of opening a browser here; it reads the code the person pastes and stores the
/// sign-in where `agy acp` reads it.
async fn code_login(core: &Arc<Core>, run: &Arc<Run>) -> Result<Option<Account>, Failure> {
    let failed = |detail: &str| Failure::setup("start", detail);
    let cwd = tempfile::Builder::new()
        .prefix("tern-antigravity-login-")
        .tempdir()
        .map_err(|_| failed("Could not create an Antigravity setup workspace."))?;
    let prepared = core
        .prepare_profile_spawn(&core.settings.environment)
        .await?;
    ensure_current(core, "start")?;
    let empty = EmptyProfile::read(core);
    let mut env = prepared.env.clone();
    env.remove("DISPLAY");
    env.remove("WAYLAND_DISPLAY");
    let mut command = tokio::process::Command::new(&prepared.command);
    command
        .args(&prepared.args)
        .arg("--login")
        .current_dir(cwd.path())
        .env_clear()
        .envs(&env)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = tern_server_process::spawn(&mut command)
        .map_err(|_| failed("Could not start Antigravity sign-in."))?;
    let (submit, answer) = oneshot::channel::<String>();
    lock(&run.state).submit = Some(submit);
    let stdin = child.stdin.take();
    let _writer = AbortOnDrop(
        tokio::spawn(async move {
            if let (Ok(answer), Some(mut stdin)) = (answer.await, stdin) {
                let _ = stdin.write_all(format!("{answer}\n").as_bytes()).await;
                let _ = stdin.flush().await;
            }
        })
        .abort_handle(),
    );
    let stderr = child.stderr.take();
    let _drain = AbortOnDrop(
        tokio::spawn(async move {
            if let Some(mut stderr) = stderr {
                let _ = tokio::io::copy(&mut stderr, &mut tokio::io::sink()).await;
            }
        })
        .abort_handle(),
    );
    // Stdout closes when agy exits, or a link that is not this sign-in's fails it first.
    if let Some(stdout) = child.stdout.take() {
        let mut lines = BufReader::new(stdout).lines();
        loop {
            let line = match lines.next_line().await {
                Ok(Some(line)) => line,
                Ok(None) => break,
                Err(_) => {
                    // Undecodable output carries no link; the rest is drained unread.
                    let _ = lines.into_inner().read_to_end(&mut Vec::new()).await;
                    break;
                }
            };
            let line = line.trim();
            if line.starts_with(CODE_LINK_PREFIX) && run.receive(line, RedirectKind::Code).is_err()
            {
                return Err(failed(
                    "Antigravity returned an invalid Google sign-in link.",
                ));
            }
        }
    }
    let status = child
        .wait()
        .await
        .map_err(|_| failed("Antigravity sign-in stopped unexpectedly."))?;
    drop(prepared);
    if !status.success() {
        return Err(failed(
            "Antigravity could not finish Google sign-in. Start sign-in again.",
        ));
    }
    ensure_current(core, "start")?;
    let fresh = empty.and_then(|profile| {
        let account = identity::account(core)?;
        (lock(&run.state).sent && profile.contains(&account)).then_some(account)
    });
    Ok(fresh)
}

struct Duplicate<'a> {
    current: &'a Account,
    previous: &'a identity::DuplicateAccount,
}

impl Duplicate<'_> {
    fn verify(&self, core: &Arc<Core>) -> Result<(), Failure> {
        self.verify_previous()?;
        if identity::account(core).as_ref() != Some(self.current) {
            return Err(Failure::setup("logout", GOOGLE_LOGOUT_UNVERIFIED));
        }
        ensure_current(core, "logout")
    }

    fn verify_previous(&self) -> Result<(), Failure> {
        if !self.previous.unchanged(self.current) {
            return Err(Failure::setup("logout", GOOGLE_LOGOUT_UNVERIFIED));
        }
        ensure_current(&self.previous.core, "logout")
    }
}

/// The sign-out's work: agy forgets the sign-in, then the account goes from the status.
async fn logout(core: &Arc<Core>, duplicate: Option<Duplicate<'_>>) -> Result<(), Failure> {
    ensure_current(core, "logout")?;
    let managed_google = core.settings.managed_google();
    if let Some(duplicate) = &duplicate {
        duplicate.verify(core)?;
    }
    if managed_google {
        google_store_present(core).await?;
    }
    let runtime = super::catalog::disposable_with(
        core,
        None,
        super::catalog::Purpose::Logout,
        Arc::new(tern_server_acp_antigravity::setup::NoClient),
    )
    .await?;
    let result = async {
        let initialized = runtime.runtime.initialize().await.map_err(Failure::Acp)?;
        if !truthy(&initialized["agentCapabilities"]["auth"]["logout"]) {
            return Err(Failure::setup(
                "logout",
                "This Antigravity version does not support sign-out. Update the provider.",
            ));
        }
        ensure_current(core, "logout")?;
        if let Some(duplicate) = &duplicate {
            duplicate.verify(core)?;
        }
        runtime
            .runtime
            .request("logout", json!({}))
            .await
            .map_err(Failure::Acp)?;
        Ok(())
    }
    .await;
    runtime.close().await;
    result?;
    if managed_google {
        // agy can acknowledge logout even when it couldn't clear the store.
        if google_store_present(core).await? {
            return Err(Failure::setup("logout", GOOGLE_LOGOUT_UNVERIFIED));
        }
        ensure_current(core, "logout")?;
    }
    if let Some(duplicate) = &duplicate {
        duplicate.verify_previous()?;
    }
    core.clear_account();
    Ok(())
}

/// Walk the managed directories below the server's state root before looking up a token.
/// A dangling link or a non-directory must not make a nested path appear absent.
async fn google_store_present(core: &Core) -> Result<bool, Failure> {
    let failed = || Failure::setup("logout", GOOGLE_LOGOUT_UNVERIFIED);
    let root = &core.host.state_dir;
    let directory = core.settings.profile.join("antigravity-acp");
    let relative = directory.strip_prefix(root).map_err(|_| failed())?;
    let mut current = root.clone();
    for part in relative {
        current.push(part);
        match tokio::fs::symlink_metadata(&current).await {
            Ok(metadata) if metadata.is_dir() => {}
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(false),
            _ => return Err(failed()),
        }
    }
    let mut present = false;
    for name in GOOGLE_TOKEN_FILES {
        match tokio::fs::symlink_metadata(directory.join(name)).await {
            Ok(metadata) if metadata.is_file() => present = true,
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            _ => return Err(failed()),
        }
    }
    Ok(present)
}

/// JavaScript's truthiness, which upstream's capability check reads.
fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(value) => *value,
        Value::Number(number) => number.as_f64().is_some_and(|number| number != 0.0),
        Value::String(text) => !text.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

/// `safeAuthFailure`: why a sign-in failed, in words for the person and never a token.
pub(crate) fn failure_detail(failure: &Failure, uses_browser: bool) -> String {
    match failure {
        Failure::Setup { detail, .. } | Failure::Refused(detail) => return detail.clone(),
        Failure::Acp(AcpError::ProcessExited { code, signal, .. }) => {
            let reason = match (signal, code) {
                (Some(signal), _) => format!(" after signal {signal}"),
                (None, Some(code)) => format!(" with code {code}"),
                (None, None) => String::new(),
            };
            return format!("Antigravity exited unexpectedly{reason}. Start sign-in again.");
        }
        Failure::Acp(AcpError::Request {
            code,
            message,
            method,
            ..
        }) => {
            let lower = message.to_lowercase();
            if message.contains("SUBSCRIPTION_REQUIRED") {
                return "Google requires an eligible Antigravity subscription for this account."
                    .into();
            }
            if ["access_denied", "denied access", "cancelled"]
                .iter()
                .any(|word| lower.contains(word))
            {
                return "Google sign-in was not approved. Start sign-in again.".into();
            }
            if method.as_deref() == Some("session/new") && *code == -32603 {
                return "Antigravity authenticated, but could not initialize a session or load models."
                    .into();
            }
            if !uses_browser && *code == -32602 {
                return "Antigravity rejected the configured credentials. Check the provider settings."
                    .into();
            }
        }
        Failure::Acp(_) => {}
    }
    if uses_browser {
        "Google sign-in failed. Start sign-in again.".into()
    } else {
        "Antigravity could not authenticate with the configured credentials.".into()
    }
}

#[cfg(test)]
mod tests;
