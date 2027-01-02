//! The local CLI's interactive sign-in. A terminal accepting the request
//! says nothing about the account. Only the provider can confirm sign-in.

use std::io;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use tern_core::{cli, dirs};
use tokio::process::Command;

use super::{
    AccountAction, AccountAsk, AccountServer, CodexMode, Context, ProvidersState, ProvidersView,
    ServerAsk, ServerProvider, Service, SharedString, pt, settings,
};

pub(super) fn offered(
    state: &ProvidersState,
    service: Service,
    provider: &ServerProvider,
    terminal: bool,
) -> bool {
    if !state.local || !state.connected {
        return false;
    }
    let saved = state.saved.get(&provider.instance_id);
    match service {
        Service::Claude => true, // Uses the server's embedded terminal.
        Service::Codex => terminal && settings::codex_mode(saved) == CodexMode::Existing,
        Service::Google => terminal && settings::runs_own_agy(saved, Some(provider)),
    }
}

pub(super) struct Attempt {
    pub(super) server: Rc<AccountServer>,
    pub(super) error: Option<SharedString>,
}

impl Attempt {
    pub(super) fn pending(&self) -> bool {
        self.error.is_none()
    }
}

impl ProvidersView {
    pub(super) fn run_login(
        &mut self,
        server: &AccountServer,
        service: Service,
        id: &str,
        cx: &mut Context<Self>,
    ) {
        let Some(state) = server.current(cx) else {
            return;
        };
        let Some(provider) = settings::provider(state.providers.as_deref().unwrap_or_default(), id)
        else {
            return;
        };
        let saved = state.saved.get(id);
        let auth = state.setup.get(id).and_then(|s| s.auth.as_ref());
        let enabled = settings::is_enabled(saved, service.driver());
        let local = offered(state, service, provider, self.launcher.is_some());
        if self.busy.contains(id)
            || self.logins.get(id).is_some_and(Attempt::pending)
            || !settings::account(service, provider, auth, enabled, local)
                .actions
                .contains(&AccountAction::RunLogin)
        {
            return;
        }
        if service == Service::Claude {
            let accounts = self.content.read(cx).asks().accounts.clone();
            let instance = id.to_owned();
            accounts.send(AccountAsk::SignInHere { instance }, cx);
            return;
        }
        let Some(terminal) = self.launcher.clone() else {
            return;
        };
        let binary = settings::run_binary(saved, Some(provider));
        let manual =
            settings::login_command(service, binary.as_deref(), state.shell).unwrap_or_default();
        let server = Rc::new(server.clone());
        let id = id.to_owned();
        self.logins.insert(
            id.clone(),
            Attempt {
                server: server.clone(),
                error: None,
            },
        );
        self.errors.remove(&id);
        cx.notify();
        // A terminal may stay attached until the person finishes. Keep the
        // UI and GPUI's worker pool free while waiting for it.
        let (done, result) = tokio::sync::oneshot::channel();
        let _ = std::thread::Builder::new()
            .name("cli-login".into())
            .spawn(move || {
                let launched = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .and_then(|runtime| {
                        runtime.block_on(terminal.launch(service, binary.as_deref()))
                    });
                let _ = done.send(launched.is_ok());
            });
        cx.spawn(async move |this, cx| {
            let launched = result.await.unwrap_or(false);
            let _ = this.update(cx, |this, cx| {
                if server.current(cx).is_none()
                    || !this
                        .logins
                        .get(&id)
                        .is_some_and(|attempt| Rc::ptr_eq(&attempt.server, &server))
                {
                    return;
                }
                cx.notify();
                if launched {
                    this.logins.remove(&id);
                    let (instance, input) = (id.clone(), settings::card_refresh(service, id));
                    server.asks.send(ServerAsk::Check { instance, input }, cx);
                } else {
                    let words = pt(cx);
                    let hint = (words.sign_in_with_cli)(&manual);
                    let error = Some(format!("{} {hint}", words.terminal_failed).into());
                    this.logins.insert(id, Attempt { server, error });
                }
            });
        })
        .detach();
    }
}

#[derive(Clone)]
pub(super) struct Terminal {
    program: PathBuf,
    #[cfg(target_os = "linux")]
    flag: &'static str,
}

impl Terminal {
    async fn launch(&self, service: Service, binary: Option<&str>) -> io::Result<()> {
        let invalid = || io::Error::other("Invalid CLI path");
        let name = binary
            .or_else(|| service.default_binary())
            .ok_or_else(invalid)?;
        if name.starts_with('-') || name.chars().any(char::is_control) {
            return Err(invalid());
        }
        let path = match settings::check_path(name, dirs::home().as_deref(), settings::probe) {
            settings::PathCheck::Runs(path) => path,
            settings::PathCheck::Command(command) => PathBuf::from(command),
            _ => return Err(invalid()),
        };
        let args = service.login_args().ok_or_else(invalid)?;
        let mut command = self.command(&path, args)?;
        let mut child = command.kill_on_drop(true).spawn()?;
        match tokio::time::timeout(Duration::from_secs(300), child.wait()).await {
            Ok(Ok(status)) if status.success() => Ok(()),
            Ok(_) => Err(io::Error::other("Terminal sign-in failed")),
            Err(elapsed) => {
                let _ = tokio::time::timeout(Duration::from_secs(1), child.kill()).await;
                Err(elapsed.into())
            }
        }
    }
}

#[cfg(target_os = "linux")]
impl Terminal {
    pub(super) fn find() -> Option<Self> {
        Self::on_path(&std::env::var("PATH").ok()?)
    }

    fn on_path(path: &str) -> Option<Self> {
        // Use launchers that accept an argv, never a shell command string.
        for (name, flag) in [
            ("xdg-terminal-exec", "--"),
            ("x-terminal-emulator", "-e"),
            ("gnome-terminal", "--"),
            ("konsole", "-e"),
            ("ptyxis", "--"),
            ("xfce4-terminal", "-x"),
            ("kitty", "--"),
            ("alacritty", "-e"),
            ("foot", "--"),
            ("xterm", "-e"),
        ] {
            if let Some(program) = cli::candidates(name, None, Some(path), None, [])
                .into_iter()
                .find(|path| cli::is_executable(path))
            {
                return Some(Self { program, flag });
            }
        }
        None
    }

    fn command(&self, path: &Path, args: &[&str]) -> io::Result<Command> {
        let mut command = Command::new(&self.program);
        command.arg(self.flag).arg(path).args(args);
        Ok(command)
    }
}

#[cfg(windows)]
impl Terminal {
    pub(super) fn find() -> Option<Self> {
        let program =
            dirs::variable("SystemRoot")?.join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
        (program.is_absolute() && cli::is_executable(&program)).then_some(Self { program })
    }

    fn command(&self, path: &Path, args: &[&str]) -> io::Result<Command> {
        const CREATE_NEW_CONSOLE: u32 = 0x10;
        let mut command = Command::new(&self.program);
        // Only fixed service arguments are PowerShell source. Pass the
        // configured program as data, including spaces and apostrophes.
        command
            .creation_flags(CREATE_NEW_CONSOLE)
            .env("TERN_LOGIN_CLI", path)
            .args(["-NoLogo", "-NoProfile", "-Command"])
            .arg(format!(
                "& $env:TERN_LOGIN_CLI {}; if (!$?) {{ exit 1 }}",
                args.join(" ")
            ));
        Ok(command)
    }
}

#[cfg(target_os = "macos")]
impl Terminal {
    pub(super) fn find() -> Option<Self> {
        let program = PathBuf::from("/usr/bin/open");
        cli::is_executable(&program).then_some(Self { program })
    }

    fn command(&self, path: &Path, args: &[&str]) -> io::Result<Command> {
        use std::io::Write as _;
        use std::os::unix::fs::OpenOptionsExt as _;
        use tern_providers::shell::Shell;
        let id = tern_core::command::new_id().0;
        let script = std::env::temp_dir().join(format!("tern-login-{id}.command"));
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o700)
            .open(&script)?;
        let binary = Shell::Posix.run(&path.to_string_lossy());
        writeln!(
            file,
            "#!/bin/zsh -l\n/bin/rm -f -- \"$0\"\n{binary} {}",
            args.join(" ")
        )?;
        let mut command = Command::new(&self.program);
        command.arg(&script);
        Ok(command)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn external_terminal_is_only_offered_when_the_launch_adapter_exists() {
        let mut state = ProvidersState {
            connected: true,
            local: true,
            ..Default::default()
        };
        for service in [Service::Codex, Service::Google, Service::Claude] {
            let mut provider = tern_providers::testing::providers()
                .into_iter()
                .find(|p| p.instance_id == service.driver())
                .unwrap();
            provider.setup_mode = Some("existing".into());
            assert!(offered(&state, service, &provider, true));
            assert_eq!(
                offered(&state, service, &provider, false),
                service == Service::Claude
            );
            state.local = false;
            assert!(!offered(&state, service, &provider, true));
            state.local = true;
            state.connected = false;
            assert!(!offered(&state, service, &provider, true));
            state.connected = true;
            if service != Service::Claude {
                let command = settings::login_command(
                    service,
                    Some("/opt/fake tools/provider"),
                    tern_providers::shell::Shell::Posix,
                )
                .expect("the CLI fallback has a command");
                assert!(command.starts_with("'/opt/fake tools/provider' "));
                state.saved.insert(
                    provider.instance_id.clone(),
                    serde_json::json!({
                        "config": { "setupMode": "managed" }
                    }),
                );
                assert!(!offered(&state, service, &provider, true));
            }
        }
    }

    // Not on macOS, Linux: they start the CLI without PowerShell.
    #[cfg(windows)]
    #[tokio::test]
    async fn powershell_takes_a_custom_cli_as_data_and_reports_cancellation() {
        use std::fs;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let root = std::env::temp_dir().join(tern_core::command::new_id().0);
        fs::create_dir(&root).unwrap();
        let binary = root.join("fake 'CLI' $HOME; false & 도구.cmd");
        fs::write(
            &binary,
            "@echo %*>\"%~dp0args\"\r\n@exit /b %TERN_CODE%\r\n",
        )
        .unwrap();
        let terminal = Terminal::find().unwrap();
        let signs_in = async |binary: &Path, service: Service, code: &str| {
            let args = service.login_args().unwrap();
            let mut command = terminal.command(binary, args).unwrap();
            // The console of its own would show on the screen.
            command
                .creation_flags(CREATE_NO_WINDOW)
                .env("TERN_CODE", code)
                .kill_on_drop(true);
            // Only stops one that hangs.
            tokio::time::timeout(Duration::from_secs(60), command.status())
                .await
                .expect("PowerShell ends")
                .unwrap()
                .success()
        };
        for (service, args) in [(Service::Codex, "login"), (Service::Google, "acp --login")] {
            assert!(signs_in(&binary, service, "0").await);
            assert_eq!(fs::read_to_string(root.join("args")).unwrap().trim(), args);
        }
        assert!(!signs_in(&binary, Service::Google, "130").await);
        fs::remove_file(&binary).unwrap();
        assert!(!signs_in(&binary, Service::Codex, "0").await);
        fs::remove_dir_all(root).unwrap();
    }

    // Not on macOS, Windows: macOS has Terminal open a script, and the test above covers Windows.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn terminal_passes_a_custom_cli_as_one_argument_and_reports_cancellation() {
        use std::fs;
        use std::os::unix::fs::PermissionsExt as _;
        let root = std::env::temp_dir().join(tern_core::command::new_id().0);
        fs::create_dir(&root).unwrap();
        let folder = root.to_str().unwrap();
        assert!(Terminal::on_path(folder).is_none());
        let write = |name: &str, script: &str| {
            let path = root.join(name);
            fs::write(&path, script).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
            path
        };
        let stub = write(
            "x-terminal-emulator",
            r#"#!/bin/sh
[ "$1" = "-e" ] || exit 2
shift
exec "$@"
"#,
        );
        let terminal = Terminal::on_path(folder).unwrap();
        let binary = write(
            "fake 'CLI' $HOME; false",
            r#"#!/bin/sh
printf '%s\n' "$@" > "$0.args"
"#,
        );
        for (service, args) in [
            (Service::Codex, "login\n"),
            (Service::Google, "acp\n--login\n"),
        ] {
            terminal.launch(service, binary.to_str()).await.unwrap();
            assert_eq!(
                fs::read_to_string(binary.with_extension("args")).unwrap(),
                args
            );
        }
        let cancel = write("cancel", "#!/bin/sh\nexit 130\n");
        assert!(
            terminal
                .launch(Service::Google, cancel.to_str())
                .await
                .is_err()
        );
        fs::remove_file(stub).unwrap();
        assert!(
            terminal
                .launch(Service::Codex, binary.to_str())
                .await
                .is_err()
        );
        fs::remove_dir_all(root).unwrap();
    }
}
