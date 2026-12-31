//! `tern-server --own <dir>` serves its own base folder, or
//! `tern-server auth pairing create --base-dir <dir>` mints a pairing code for it.

use std::fs::File;
use std::io::{ErrorKind, IsTerminal, Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use tern_server::own;
use tern_server_acp_antigravity::profile::{BROWSER_HELPER_SUBCOMMAND, run_browser_helper};
use tern_server_auth::remote::DeviceAccess;
use tern_server_store::work::{Work, awaited};
use tokio::net::TcpListener;
use tracing_subscriber::EnvFilter;

mod input;
mod managed_codex_token;
mod power;

/// How long the tests wait for what must come. It only stops a test that hangs, so it is far more
/// than a slow computer needs.
#[cfg(test)]
const PATIENCE: std::time::Duration = std::time::Duration::from_secs(60);

const USAGE: &str =
    "usage: tern-server [--listen <address:port>] [--listen-remote <address:port>] --own <dir>
                   [--exit-with-stdin] [--no-dev-session] [--app-session]
       tern-server codex-shadow-login --base-dir <absolute-dir> <instance-id>
       tern-server take-in-import <dir>
       tern-server auth pairing create --base-dir <dir> [--json] [--label <label>] [--ttl <ttl>]
                   [--access read|reply|full | --scope <scope>...] [--base-url <url>]

  --listen           where to accept clients (default 127.0.0.1:3780; port 0 picks a free one)
  --listen-remote    where to accept clients from other computers, whose sessions cannot change
                     the server's settings, providers or devices. An address on this computer:
                     put what ends TLS, such as a reverse proxy, in front of it
  --own              the base folder to serve; a new one starts with an empty database. Prints a
                     session token for development to stderr
  --exit-with-stdin  stop when standard input closes or the app that started it exits
  --no-dev-session   issue no session at start; clients pair with a code
  --app-session      issue tern's app a session at start, revoking the one an earlier start
                     issued, and print `tern-server session <token>` to standard output before
                     the listening line

`take-in-import` puts the backup file tern's app opened for the base folder in place, prints how
that went as JSON and exits. A server that starts does the same first (docs/backup.md).

`auth pairing create` mints a one-time pairing code in the base folder, as `t3 auth pairing
create` does, whether or not the server runs. The code is valid for 5 minutes unless --ttl
says otherwise (such as 2m, 1h or 30d). A device paired with it can read projects and threads.
With --access reply it can also start threads, send messages and answer approvals, so it can run
code on this computer through agents. With --access full it can also use terminals, files, Git
and the browser tab. --scope grants exactly the scopes it names instead.

`tern-server acp-mcp-bridge` and `tern-server acp-mcp-call <tool> <arguments-json | ->` are what
an ACP agent runs to reach its thread's MCP server, with TERN_ACP_MCP_ENDPOINT and
TERN_ACP_MCP_AUTHORIZATION set. `tern-server antigravity-browser-helper <url>` is what a managed
Antigravity agent runs in place of a browser while it signs in.

Once it listens, it prints `tern-server listening on http://<address:port>` to standard output,
and then `tern-server listening for remote clients on http://<address:port>` with --listen-remote.

TERN_NODE names the Node that runs the Claude agent SDK through tern's Node program: the packed
one in TERN_BRIDGE, else the one installed beside tern-server, else its source in this
repository, once `npm ci --omit=optional` has installed its packages in bridge/. Without them
every other provider runs, and Claude shows that Node is missing.

Set RUST_LOG=tern_server=debug to log each RPC and how long it took.";

struct Args {
    listen: String,
    listen_remote: Option<String>,
    mode: Mode,
    exit_with_stdin: bool,
}

enum Mode {
    Own {
        dir: PathBuf,
        dev_session: bool,
        app_session: bool,
    },
    TakeInImport(PathBuf),
    Pairing(Pairing),
}

/// `auth pairing create`.
struct Pairing {
    base_dir: PathBuf,
    json: bool,
    label: Option<String>,
    ttl_ms: i64,
    scopes: Vec<String>,
    base_url: Option<url::Url>,
}

/// Reads a duration such as `5m`, `1h`, `30d` or `15 minutes`, in milliseconds.
fn parse_ttl(text: &str) -> Option<i64> {
    let text = text.trim();
    let split = text
        .find(|c: char| !c.is_ascii_digit() && c != '.')
        .unwrap_or(text.len());
    let (number, unit) = text.split_at(split);
    let number: f64 = number.parse().ok()?;
    let unit_ms = match unit.trim().to_ascii_lowercase().as_str() {
        "ms" | "millis" | "millisecond" | "milliseconds" => 1.0,
        "s" | "sec" | "secs" | "second" | "seconds" => 1e3,
        "m" | "min" | "mins" | "minute" | "minutes" => 6e4,
        "h" | "hr" | "hrs" | "hour" | "hours" => 3.6e6,
        "d" | "day" | "days" => 8.64e7,
        "w" | "week" | "weeks" => 6.048e8,
        _ => return None,
    };
    let ms = (number * unit_ms).round();
    (ms > 0.0 && ms < 8.64e15).then_some(ms as i64)
}

fn parse_pairing(mut args: impl Iterator<Item = String>) -> Result<Pairing, String> {
    let mut base_dir = None;
    let mut json = false;
    let mut label = None;
    let mut ttl_ms = own::access::pairing::DEFAULT_TTL_MS;
    let mut scopes: Vec<String> = Vec::new();
    let mut access = None;
    let mut base_url = None;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--base-dir" => {
                base_dir = Some(PathBuf::from(
                    args.next().ok_or("--base-dir needs a value")?,
                ));
            }
            "--json" => json = true,
            "--label" => label = Some(args.next().ok_or("--label needs a value")?),
            "--ttl" => {
                let text = args.next().ok_or("--ttl needs a value")?;
                ttl_ms = parse_ttl(&text).ok_or(format!("--ttl cannot read {text}"))?;
            }
            "--scope" => {
                let scope = args.next().ok_or("--scope needs a value")?;
                if !own::access::GRANT_SCOPES.contains(&scope.as_str()) {
                    return Err(format!("unknown scope {scope}"));
                }
                if !scopes.contains(&scope) {
                    scopes.push(scope);
                }
            }
            "--access" => {
                let name = args.next().ok_or("--access needs a value")?;
                access = Some(
                    DeviceAccess::parse(&name)
                        .ok_or(format!("--access takes read, reply or full, not {name}"))?,
                );
            }
            "--base-url" => {
                let text = args.next().ok_or("--base-url needs a value")?;
                let url = url::Url::parse(&text)
                    .ok()
                    .filter(|url| matches!(url.scheme(), "http" | "https"))
                    .ok_or(format!(
                        "--base-url needs an http:// or https:// URL, not {text}"
                    ))?;
                base_url = Some(url);
            }
            "-h" | "--help" => return Err(String::new()),
            other => return Err(format!("unknown argument {other}")),
        }
    }
    if access.is_some() && !scopes.is_empty() {
        return Err("use --access or --scope, not both".into());
    }
    if scopes.is_empty() {
        let granted = access.unwrap_or_default().scopes();
        scopes = granted.iter().map(|&scope| scope.to_owned()).collect();
    }
    Ok(Pairing {
        base_dir: base_dir.ok_or("--base-dir is required")?,
        json,
        label: label
            .map(|label| label.trim().to_owned())
            .filter(|label| !label.is_empty()),
        ttl_ms,
        scopes,
        base_url,
    })
}

/// The line printed once the listener is bound, which tern waits for.
const LISTENING: &str = "tern-server listening on http://";
/// The line printed after it with `--listen-remote`.
const LISTENING_REMOTE: &str = "tern-server listening for remote clients on http://";

fn parse(args: impl Iterator<Item = String>) -> Result<Args, String> {
    let mut args = args.peekable();
    if args.peek().map(String::as_str) == Some("auth") {
        args.next();
        if args.next().as_deref() != Some("pairing") || args.next().as_deref() != Some("create") {
            return Err("the auth command is `auth pairing create`".into());
        }
        return Ok(Args {
            listen: String::new(),
            listen_remote: None,
            mode: Mode::Pairing(parse_pairing(args)?),
            exit_with_stdin: false,
        });
    }
    if args.peek().is_some_and(|arg| arg == "take-in-import") {
        let (_, dir, rest) = (args.next(), args.next(), args.next());
        let (Some(dir), None) = (dir, rest) else {
            return Err("take-in-import takes the base folder".into());
        };
        return Ok(Args {
            listen: String::new(),
            listen_remote: None,
            mode: Mode::TakeInImport(dir.into()),
            exit_with_stdin: false,
        });
    }
    let mut listen = "127.0.0.1:3780".to_owned();
    let mut listen_remote = None;
    let mut exit_with_stdin = false;
    let mut own = None;
    let mut dev_session = true;
    let mut app_session = false;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--listen" => listen = args.next().ok_or("--listen needs a value")?,
            "--listen-remote" => {
                listen_remote = Some(args.next().ok_or("--listen-remote needs a value")?);
            }
            "--exit-with-stdin" => exit_with_stdin = true,
            "--own" => own = Some(PathBuf::from(args.next().ok_or("--own needs a value")?)),
            "--no-dev-session" => dev_session = false,
            "--app-session" => app_session = true,
            "-h" | "--help" => return Err(String::new()),
            other => return Err(format!("unknown argument {other}")),
        }
    }
    let mode = Mode::Own {
        dir: own.ok_or("--own is required")?,
        dev_session,
        app_session,
    };
    Ok(Args {
        listen,
        listen_remote,
        mode,
        exit_with_stdin,
    })
}

/// How often the server checks that the app that started it still runs.
#[cfg(unix)]
const PARENT_CHECK: Duration = Duration::from_millis(500);
/// How long tasks have to end once the server stops.
const SHUTDOWN_GRACE: Duration = Duration::from_secs(1);
const DEVICE_SHUTDOWN_GRACE: Duration = Duration::from_secs(15);

/// Stops the process once the app that started it goes. The app holds the
/// other end of `input`, so it closes when the app quits or crashes;
/// in case something else keeps the pipe open, it also stops once its parent
/// is no longer the app.
///
/// With `work`, each line that comes in asks for it, and is answered with one
/// ([`tell`]).
fn exit_with_parent(mut input: File, work: Option<Arc<Work>>) {
    std::thread::spawn(move || {
        let mut buffer = [0; 64];
        loop {
            match input.read(&mut buffer) {
                Ok(read) if read > 0 => {
                    for _ in buffer[..read].iter().filter(|byte| **byte == b'\n') {
                        tell(work.as_deref());
                    }
                }
                Err(error) if error.kind() == ErrorKind::Interrupted => {}
                _ => break,
            }
        }
        tracing::info!("standard input closed; stopping");
        stop();
    });
    watch_parent(stop);
}

/// What comes before the three numbers of [`Work`] on a line of standard output.
const DATABASE_WORK: &str = "tern-server database work ";

/// Prints what the database has done, for the benchmark that asked the server to count it
/// (`scripts/benchmark-server/server.mjs`). Without one there is nothing to print.
fn tell(work: Option<&Work>) {
    let Some(work) = work else { return };
    let mut stdout = std::io::stdout();
    let _ = writeln!(stdout, "{DATABASE_WORK}{work}");
    let _ = stdout.flush();
}

/// Stops once its parent is no longer the app that started it.
#[cfg(unix)]
fn watch_parent(stop: fn() -> !) {
    let parent = std::os::unix::process::parent_id();
    std::thread::spawn(move || {
        while std::os::unix::process::parent_id() == parent {
            std::thread::sleep(PARENT_CHECK);
        }
        tracing::info!("the app that started it exited; stopping");
        stop();
    });
}

/// Stops once the app that started it has ended. The agents and commands the
/// server runs end with it (`tern-server-process`).
#[cfg(windows)]
fn watch_parent(stop: fn() -> !) {
    std::thread::spawn(move || {
        if let Err(error) = tern_server_process::wait_for_parent() {
            tracing::warn!(%error, "could not watch the app that started it");
            return;
        }
        tracing::info!("the app that started it exited; stopping");
        stop();
    });
}

/// The runtime file own mode wrote, which it removes when it stops.
static RUNTIME_FILE: OnceLock<PathBuf> = OnceLock::new();

fn clear_runtime_file() {
    if let Some(state_dir) = RUNTIME_FILE.get() {
        own::runtime::clear(state_dir, std::process::id());
    }
}

/// Stops the process now, removing the runtime file first.
fn stop() -> ! {
    clear_runtime_file();
    std::process::exit(0);
}

/// Drops the allocator setting tern's app starts the server with
/// (`crates/connections/src/front.rs`). The allocator read it before `main`,
/// and the agents, terminals and commands the server runs would inherit it.
#[cfg(target_os = "macos")]
// `remove_var` is unsafe because another thread may read the environment
// meanwhile. `main` calls this first, before it starts any thread.
#[allow(unsafe_code)]
fn drop_allocator_setting() {
    unsafe { std::env::remove_var("MallocSpaceEfficient") };
}

fn main() -> ExitCode {
    #[cfg(target_os = "macos")]
    drop_allocator_setting();
    // A parent may start it with signals blocked, as a GPUI background
    // thread has them, and every thread inherits the mask. SIGTERM would then
    // wait forever, and Ctrl-C and child exits would never arrive.
    #[cfg(unix)]
    let _ = nix::sys::signal::SigSet::empty().thread_set_mask();
    let mut args = std::env::args_os().skip(1);
    if args
        .next()
        .is_some_and(|name| name == tern_server_codex::managed_token::AUTH_COMMAND)
    {
        return managed_codex_token::run(args);
    }
    if std::env::args_os()
        .nth(1)
        .is_some_and(|arg| arg == "codex-shadow-login")
    {
        let args = std::env::args_os().skip(2).collect::<Vec<_>>();
        if let [flag, base, id] = args.as_slice()
            && flag == "--base-dir"
            && let Some(id) = id.to_str()
        {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build();
            return with_runtime(runtime, |runtime| {
                match runtime.block_on(tern_server_codex::provider::shadow::login(
                    Path::new(base),
                    id,
                )) {
                    Ok(()) => ExitCode::SUCCESS,
                    Err(message) => {
                        eprintln!("{message}");
                        ExitCode::FAILURE
                    }
                }
            });
        }
        eprintln!("usage: tern-server codex-shadow-login --base-dir <absolute-dir> <instance-id>");
        return ExitCode::FAILURE;
    }
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Some(command) = args
        .first()
        .filter(|command| matches!(command.as_str(), "acp-mcp-bridge" | "acp-mcp-call"))
    {
        return acp_mcp(command, &args[1..]);
    }
    if args.first().map(String::as_str) == Some(BROWSER_HELPER_SUBCOMMAND) {
        // What a managed Antigravity agent runs in place of a browser while it signs in.
        let url = args.get(1).map_or("", String::as_str);
        return ExitCode::from(u8::try_from(run_browser_helper(url)).unwrap_or(1));
    }
    let args = match parse(args.into_iter()) {
        Ok(args) => args,
        Err(error) => {
            if !error.is_empty() {
                eprintln!("{error}\n");
            }
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_ansi(std::io::stderr().is_terminal())
        // Once the app that read standard error is gone, writing to it fails;
        // reporting that would panic the logging thread.
        .log_internal_errors(false)
        .with_env_filter(
            EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| EnvFilter::new("tern_server=info")),
        )
        .init();
    let mut app_input = None;
    if matches!(args.mode, Mode::Own { .. }) {
        // Before the login shell, the first program it starts.
        match input::set_aside() {
            Ok(input) => app_input = args.exit_with_stdin.then_some(input),
            Err(error) => {
                eprintln!(
                    "Cannot keep standard input from the programs the server starts: {error}. \
                     Check available system resources and retry."
                );
                return ExitCode::FAILURE;
            }
        }
        // As upstream's server does at start, before anything reads the environment.
        own::login_shell::hydrate();
    }
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build();
    with_runtime(runtime, |runtime| {
        let code = match args.mode {
            Mode::Own {
                dir,
                dev_session,
                app_session,
            } => runtime.block_on(run_own(
                &args.listen,
                args.listen_remote.as_deref(),
                dir,
                app_input,
                Sessions {
                    dev: dev_session,
                    app: app_session,
                },
            )),
            Mode::TakeInImport(dir) => take_in_import(&dir),
            Mode::Pairing(pairing) => create_pairing(&pairing),
        };
        runtime.shutdown_timeout(SHUTDOWN_GRACE);
        code
    })
}

fn take_in_import(base_dir: &Path) -> ExitCode {
    let taken = own::Own::take_in_import(base_dir).map_err(|error| error.to_string());
    match taken.and_then(|last| serde_json::to_string(&last).map_err(|error| error.to_string())) {
        Ok(last) => {
            println!("{last}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("Cannot take in the backup: {error}");
            ExitCode::FAILURE
        }
    }
}

fn with_runtime(
    runtime: std::io::Result<tokio::runtime::Runtime>,
    run: impl FnOnce(tokio::runtime::Runtime) -> ExitCode,
) -> ExitCode {
    match runtime {
        Ok(runtime) => run(runtime),
        Err(error) => {
            let _ = writeln!(
                std::io::stderr(),
                "Cannot start the server runtime: {error}. Check available system resources and retry."
            );
            ExitCode::FAILURE
        }
    }
}

/// `acp-mcp-bridge` and `acp-mcp-call`, which an ACP agent runs to reach the thread's MCP
/// server (`tern_server_acp_adapter::mcp_bridge`). Nothing is logged: standard output is the
/// agent's.
fn acp_mcp(command: &str, args: &[String]) -> ExitCode {
    use tern_server_acp_adapter::mcp_bridge;

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build();
    with_runtime(runtime, |runtime| {
        ExitCode::from(runtime.block_on(mcp_bridge::run(
            command,
            args,
            mcp_bridge::Environment::from_env(),
            tokio::io::stdin(),
            tokio::io::stdout(),
            tokio::io::stderr(),
        )))
    })
}

/// Binds `listen`, then prints where it listens for the app that started it, once `ready`
/// has run.
async fn bind<F: Future<Output = ()>>(
    listen: &str,
    ready: impl FnOnce(&TcpListener) -> F,
) -> Option<(TcpListener, String)> {
    let listener = match TcpListener::bind(listen).await {
        Ok(listener) => listener,
        Err(error) => {
            eprintln!("cannot listen on {listen}: {error}");
            return None;
        }
    };
    let address = listener
        .local_addr()
        .map_or_else(|_| listen.to_owned(), |address| address.to_string());
    ready(&listener).await;
    let mut stdout = std::io::stdout();
    let _ = writeln!(stdout, "{LISTENING}{address}");
    let _ = stdout.flush();
    Some((listener, address))
}

/// `auth pairing create`: writes a pairing link to the base folder's database and prints its
/// code, as `t3 auth pairing create` does.
fn create_pairing(pairing: &Pairing) -> ExitCode {
    let state_dir = pairing.base_dir.join("userdata");
    let db = match own::db::Database::open(&state_dir) {
        Ok(db) => Arc::new(db),
        Err(error) => {
            eprintln!("{error}");
            return ExitCode::FAILURE;
        }
    };
    let access = own::access::Access::new(db, &state_dir);
    let now_ms = jiff::Timestamp::now().as_millisecond();
    let link = match access.create_link(
        &pairing.scopes,
        pairing.label.as_deref(),
        pairing.ttl_ms,
        now_ms,
    ) {
        Ok(link) => link,
        Err(error) => {
            eprintln!("cannot create a pairing link: {error:?}");
            return ExitCode::FAILURE;
        }
    };
    let pair_url = pairing.base_url.as_ref().and_then(|base| {
        let mut url = base.join("/pair").ok()?;
        url.set_fragment(Some(&format!("token={}", link.credential)));
        Some(url.to_string())
    });
    let expires_at = own::iso(link.expires_at_ms);
    if pairing.json {
        let mut output = serde_json::Map::new();
        output.insert("id".into(), link.id.into());
        output.insert("credential".into(), link.credential.into());
        if let Some(label) = link.label {
            output.insert("label".into(), label.into());
        }
        output.insert("scopes".into(), link.scopes.into());
        output.insert("expiresAt".into(), expires_at.into());
        if let Some(pair_url) = pair_url {
            output.insert("pairUrl".into(), pair_url.into());
        }
        println!("{:#}", serde_json::Value::Object(output));
    } else {
        println!("Issued client pairing token {}.", link.id);
        println!("Token: {}", link.credential);
        println!("Scopes: {}", link.scopes.join(" "));
        if let Some(pair_url) = pair_url {
            println!("Pair URL: {pair_url}");
        }
        println!("Expires at: {expires_at}");
    }
    ExitCode::SUCCESS
}

/// Ctrl-C and SIGTERM, caught from when it is made: a signal that comes before the server waits
/// for it still stops it cleanly, rather than with the default action.
#[cfg(unix)]
struct ShutdownSignals {
    interrupt: Option<tokio::signal::unix::Signal>,
    terminate: Option<tokio::signal::unix::Signal>,
}

#[cfg(unix)]
impl ShutdownSignals {
    fn catch() -> Self {
        use tokio::signal::unix::{SignalKind, signal};
        Self {
            interrupt: signal(SignalKind::interrupt()).ok(),
            terminate: signal(SignalKind::terminate()).ok(),
        }
    }

    /// Waits for Ctrl-C or SIGTERM.
    async fn wait(mut self) {
        async fn next(signal: Option<&mut tokio::signal::unix::Signal>) {
            match signal {
                Some(signal) => {
                    signal.recv().await;
                }
                None => std::future::pending().await,
            }
        }
        tokio::select! {
            () = next(self.interrupt.as_mut()) => {}
            () = next(self.terminate.as_mut()) => {}
        }
    }
}

/// Ctrl-C and the console closing, Windows's counterparts of Ctrl-C and
/// SIGTERM, caught from when it is made.
#[cfg(windows)]
struct ShutdownSignals {
    interrupt: Option<tokio::signal::windows::CtrlC>,
    close: Option<tokio::signal::windows::CtrlClose>,
}

#[cfg(windows)]
impl ShutdownSignals {
    fn catch() -> Self {
        Self {
            interrupt: tokio::signal::windows::ctrl_c().ok(),
            close: tokio::signal::windows::ctrl_close().ok(),
        }
    }

    /// Waits for Ctrl-C or the console closing.
    async fn wait(mut self) {
        let interrupt = async {
            match self.interrupt.as_mut() {
                Some(signal) => {
                    signal.recv().await;
                }
                None => std::future::pending().await,
            }
        };
        let close = async {
            match self.close.as_mut() {
                Some(signal) => {
                    signal.recv().await;
                }
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            () = interrupt => {}
            () = close => {}
        }
    }
}

/// The Node program whose `claude-adapter` subcommand runs the Claude agent SDK, from the
/// environment: the packed one in `TERN_BRIDGE`, else the one installed beside tern-server,
/// else its source in this repository when its packages are installed. All run with `TERN_NODE`.
fn bridge_command() -> Option<tern_server::bridge::Command> {
    let node = PathBuf::from(std::env::var_os("TERN_NODE")?);
    let packed = std::env::var_os("TERN_BRIDGE")
        .map(PathBuf::from)
        .or_else(|| {
            std::env::current_exe()
                .ok()
                .and_then(|exe| own::packed_bridge_beside(&exe))
        });
    if let Some(folder) = packed {
        return Some(own::packed_bridge(&node, &folder));
    }
    match own::source_bridge_missing() {
        None => Some(own::source_bridge(&node)),
        Some(missing) => {
            tracing::warn!("TERN_NODE is set, but Claude's Node program cannot run: {missing}");
            None
        }
    }
}

/// The sessions own mode issues at start.
struct Sessions {
    /// One for development, printed to standard error.
    dev: bool,
    /// tern's app's, printed to standard output for the app that started it.
    app: bool,
}

/// What own mode prints before tern's app session, which the app reads and never logs.
const APP_SESSION: &str = "tern-server session ";

async fn run_own(
    listen: &str,
    listen_remote: Option<&str>,
    dir: PathBuf,
    app_input: Option<File>,
    sessions: Sessions,
) -> ExitCode {
    // Caught before the listening line, which tells a parent it may stop the server.
    let signals = ShutdownSignals::catch();
    let bridge = bridge_command();
    let cwd = std::env::current_dir().unwrap_or_else(|_| dir.clone());
    let opened = awaited(|| {
        if sessions.app {
            own::Own::open_for_app(&dir, cwd)
        } else {
            own::Own::open(&dir, cwd)
        }
    });
    let own = match opened {
        Ok(own) => own,
        Err(error) => {
            eprintln!("{error}");
            return ExitCode::FAILURE;
        }
    };
    let _watcher = match own.settings.watch() {
        Ok(watcher) => watcher,
        Err(error) => {
            eprintln!("cannot watch {}: {error}", own.settings.path().display());
            return ExitCode::FAILURE;
        }
    };
    if sessions.app {
        let now_ms = jiff::Timestamp::now().as_millisecond();
        match awaited(|| own.access.issue_app_session(now_ms)) {
            Ok(issued) => {
                let mut stdout = std::io::stdout();
                let _ = writeln!(stdout, "{APP_SESSION}{}", issued.token);
                let _ = stdout.flush();
            }
            Err(error) => {
                eprintln!("cannot issue tern's session: {error:?}");
                return ExitCode::FAILURE;
            }
        }
    }
    let remote = match listen_remote {
        Some(address) => match own::remote::bind(address).await {
            Ok(remote) => Some(remote),
            Err(error) => {
                eprintln!("{error}");
                return ExitCode::FAILURE;
            }
        },
        None => None,
    };
    // The runtime file is in place before the listening line, so whoever waits for the line
    // finds the file too.
    let ready = |listener: &TcpListener| {
        let address = listener.local_addr().ok();
        let (own, state_dir) = (own.clone(), dir.join("userdata"));
        async move {
            if let Some(address) = address {
                own.describe(address.port()).await;
                write_runtime_file(&state_dir, address);
            }
        }
    };
    // Before the listening line, so whoever waits for that knows whether this server counts.
    tell(own.db.work().map(Arc::as_ref));
    let Some((listener, listen)) = bind(listen, ready).await else {
        return ExitCode::FAILURE;
    };
    if let Some(input) = app_input {
        exit_with_parent(input, own.db.work().cloned());
    }
    if let Some(address) = remote.as_ref().and_then(|remote| remote.local_addr().ok()) {
        let mut stdout = std::io::stdout();
        let _ = writeln!(stdout, "{LISTENING_REMOTE}{address}");
        let _ = stdout.flush();
    }
    tracing::info!(%listen, base_dir = %dir.display(), "serving the base folder itself");
    // The provider registry and the adapters run here either way; Node runs only Claude's SDK.
    match bridge {
        Some(bridge) => own.attach_bridge(bridge),
        None => own.start_providers(),
    }
    if let Err(error) = own
        .source_control
        .enable_github_from_environment(own.settings.clone())
    {
        tracing::error!(%error, "could not start Rust source control reads");
        return ExitCode::FAILURE;
    }
    own.recover(own::turns::recovery::Trigger::Startup).await;
    let sleep_policy = tokio::spawn(power::run(own.db.clone(), own.settings.clone()));
    own.import_legacy_transcripts_later();
    own.maintain_database();
    own.settle_threads_automatically();
    own.follow_pull_requests();
    own.follow_delegations();
    own.run_scheduled_tasks();
    own.recover_limited_threads();
    if sessions.dev {
        let now_ms = jiff::Timestamp::now().as_millisecond();
        match own.access.issue_cli_session("tern-server --own", now_ms) {
            // Printed to the terminal only, never logged or written to disk.
            Ok(issued) => eprintln!("TERN_SERVER=ws://{listen} TERN_TOKEN={}", issued.token),
            Err(error) => eprintln!("cannot issue a development session: {error:?}"),
        }
    }
    if let Some(remote) = remote
        && let Err(error) = own.remote.serve(&own, remote).await
    {
        // What runs by now is not given up for it: this computer's own clients are served.
        tracing::error!(?error, "could not serve remote clients");
    }
    let serving = own.clone();
    let code = tokio::select! {
        result = own::serve(listener, serving) => {
            if let Err(error) = result {
                eprintln!("stopped accepting connections: {error}");
                ExitCode::FAILURE
            } else {
                ExitCode::SUCCESS
            }
        }
        () = signals.wait() => ExitCode::SUCCESS,
    };
    sleep_policy.abort();
    let _ = sleep_policy.await;
    own.recover(own::turns::recovery::Trigger::Shutdown).await;
    own.terminals.shutdown().await;
    let _ = tokio::time::timeout(DEVICE_SHUTDOWN_GRACE, own.devices.shutdown_hosts()).await;
    clear_runtime_file();
    code
}

/// Says where own mode listens, for the `t3` CLI and tern.
fn write_runtime_file(state_dir: &Path, address: std::net::SocketAddr) {
    let started_at = own::iso(jiff::Timestamp::now().as_millisecond());
    let state = own::runtime::state(address, std::process::id(), &started_at);
    match own::runtime::write(state_dir, &state) {
        Ok(()) => {
            let _ = RUNTIME_FILE.set(state_dir.to_owned());
        }
        Err(error) => tracing::warn!(%error, "could not write the runtime file"),
    }
}

#[cfg(test)]
mod startup_tests {
    use super::*;

    #[test]
    fn runtime_failure_stops_before_running_the_command() {
        let error = std::io::Error::other("test runtime unavailable");
        let code = with_runtime(Err(error), |_| panic!("command ran without a runtime"));
        assert_eq!(code, ExitCode::FAILURE);
    }

    #[tokio::test]
    async fn a_busy_port_never_signals_readiness() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let result = bind(&address, |_| async { panic!("reported ready") }).await;
        assert!(result.is_none());
    }
}
