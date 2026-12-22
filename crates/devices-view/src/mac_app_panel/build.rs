//! Finding the Mac apps the thread's Xcode project builds, building one with
//! `xcodebuild` as its log streams into the picker, and launching what it
//! built.

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};

use gpui_kit::*;
use tern_devices::mac_app::xcode_build::{
    BuildLog, MacScheme, build_arguments, derived_data, derived_data_root, find_containers,
    mac_product, schemes, settings_arguments,
};

use super::MacAppPanel;

/// How many projects, and schemes of each, tern reads, so a big repository
/// does not keep `xcodebuild` busy.
const CONTAINERS_READ: usize = 3;
const SCHEMES_READ: usize = 8;

/// The Mac apps the thread's folder builds.
#[derive(Debug, Clone, Default, PartialEq)]
pub(super) enum Xcode {
    /// No folder, or no project in it that builds a Mac app.
    #[default]
    None,
    Reading,
    /// The folder has a project, and no Xcode is found to build it.
    Missing,
    Found(Vec<MacScheme>),
}

/// A build of a scheme, as it runs and after.
pub(super) struct Build {
    pub scheme: MacScheme,
    pub log: BuildLog,
    pub state: BuildState,
    child: Arc<Mutex<Option<Child>>>,
    _task: Task<()>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum BuildState {
    Running,
    Succeeded,
    Failed,
}

/// What the build sends the panel: a line of its log, then how it ended.
enum Message {
    Line(String),
    Done(Result<bool, String>),
}

impl Build {
    pub fn running(&self) -> bool {
        self.state == BuildState::Running
    }
}

/// The Xcode setting the device tab reads.
fn chosen_xcode(cx: &App) -> Option<String> {
    cx.try_global::<crate::prefs::Prefs>()
        .and_then(|prefs| prefs.xcode_path.clone())
}

/// The developer folder and `xcodebuild` of the Xcode to build with: the
/// one the device tab reads, as the setting chose it or as `xcode-select`
/// did.
fn find_xcodebuild(chosen: Option<&str>) -> Option<(PathBuf, PathBuf)> {
    let developer = crate::xcode::developer_dir(chosen)?;
    let tool = developer.join("usr/bin/xcodebuild");
    tool.is_file().then_some((developer, tool))
}

/// Where tern's builds go: beside Xcode's DerivedData, wherever it is.
fn derived_root() -> PathBuf {
    let custom = Command::new("/usr/bin/defaults")
        .args(["read", "com.apple.dt.Xcode", "IDECustomDerivedDataLocation"])
        .output()
        .ok()
        .filter(|output| output.status.success())
        .map(|output| String::from_utf8_lossy(&output.stdout).into_owned());
    let home = tern_core::dirs::home().unwrap_or_default();
    let root = derived_data_root(custom.as_deref(), &home);
    // DerivedData is often a link to another disk; builds go where it leads.
    root.canonicalize().unwrap_or(root)
}

fn run(tool: &Path, developer: &Path, arguments: &[String]) -> Option<String> {
    let output = Command::new(tool)
        .args(arguments)
        .env("DEVELOPER_DIR", developer)
        .stdin(Stdio::null())
        .output()
        .ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).into_owned())
}

fn read_dir(dir: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(dir)
        .map(|entries| entries.flatten().map(|entry| entry.path()).collect())
        .unwrap_or_default()
}

impl MacAppPanel {
    /// Looks for the Mac apps the thread's folder builds.
    pub(super) fn read_xcode(&mut self, cx: &mut Context<Self>) {
        let Some(folder) = self.folder.clone() else {
            self.xcode = Xcode::None;
            cx.notify();
            return;
        };
        self.xcode = Xcode::Reading;
        let chosen = chosen_xcode(cx);
        let read = cx.background_executor().spawn({
            let folder = folder.clone();
            async move {
                let containers = find_containers(&folder, read_dir);
                if containers.is_empty() {
                    return Xcode::None;
                }
                let Some((developer, tool)) = find_xcodebuild(chosen.as_deref()) else {
                    return Xcode::Missing;
                };
                let root = derived_root();
                let mut found = Vec::new();
                for container in containers.into_iter().take(CONTAINERS_READ) {
                    let mut listing: Vec<String> = container.arguments().into();
                    listing.extend(["-list".to_owned(), "-json".to_owned()]);
                    let Some(list) = run(&tool, &developer, &listing) else {
                        continue;
                    };
                    let derived = derived_data(&root, &container);
                    for scheme in schemes(&list).into_iter().take(SCHEMES_READ) {
                        let arguments = settings_arguments(&container, &scheme, &derived);
                        let product = run(&tool, &developer, &arguments)
                            .and_then(|settings| mac_product(&settings));
                        if let Some(product) = product {
                            found.push(MacScheme {
                                container: container.clone(),
                                scheme,
                                product,
                            });
                        }
                    }
                }
                match found.is_empty() {
                    true => Xcode::None,
                    false => Xcode::Found(found),
                }
            }
        });
        cx.spawn(async move |this, cx| {
            let xcode = read.await;
            let _ = this.update(cx, |this, cx| {
                // The thread on screen may have changed meanwhile.
                if this.folder.as_ref() == Some(&folder) {
                    this.xcode = xcode;
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    /// Builds `scheme` for this Mac, streaming its log, then launches the
    /// app it built in place of an earlier build that runs.
    pub(super) fn build(&mut self, scheme: MacScheme, cx: &mut Context<Self>) {
        if self.build.as_ref().is_some_and(Build::running) {
            return;
        }
        let Some((developer, tool)) = find_xcodebuild(chosen_xcode(cx).as_deref()) else {
            self.xcode = Xcode::Missing;
            cx.notify();
            return;
        };
        let (messages, mut received) = tokio::sync::mpsc::unbounded_channel();
        let child = Arc::new(Mutex::new(None));
        {
            let child = child.clone();
            let scheme = scheme.clone();
            cx.background_executor()
                .spawn(async move {
                    let result = run_build(&tool, &developer, &scheme, &child, &messages);
                    let _ = messages.send(Message::Done(result));
                })
                .detach();
        }
        let task = cx.spawn(async move |this, cx| {
            while let Some(first) = received.recv().await {
                let mut batch = vec![first];
                while let Ok(next) = received.try_recv() {
                    batch.push(next);
                }
                let alive = this.update(cx, |this, cx| {
                    for message in batch {
                        this.take_message(message, cx);
                    }
                    this.log_scroll.scroll_to_bottom();
                    cx.notify();
                });
                if alive.is_err() {
                    return;
                }
            }
        });
        self.build = Some(Build {
            scheme,
            log: BuildLog::default(),
            state: BuildState::Running,
            child,
            _task: task,
        });
        cx.notify();
    }

    fn take_message(&mut self, message: Message, cx: &mut Context<Self>) {
        let Some(build) = &mut self.build else {
            return;
        };
        let result = match message {
            Message::Line(line) => {
                build.log.push(line);
                return;
            }
            Message::Done(result) => result,
        };
        if let Err(error) = &result {
            build.log.push(error.clone());
        }
        let succeeded = result.unwrap_or(false);
        build.state = match succeeded {
            true => BuildState::Succeeded,
            false => BuildState::Failed,
        };
        // A failed build shows its log, as Xcode shows its issues; one that
        // built folds it away.
        self.log_open = !succeeded;
        if succeeded {
            let app = build.scheme.product.app.clone();
            let earlier = crate::mac_app::running_from(&app);
            self.launch(app, earlier, cx);
        }
    }

    /// Stops the build that runs.
    pub(super) fn stop_build(&mut self, cx: &mut Context<Self>) {
        if let Some(build) = &self.build
            && let Ok(mut child) = build.child.lock()
            && let Some(child) = child.as_mut()
        {
            let _ = child.kill();
        }
        cx.notify();
    }
}

/// The name a scheme's project shows under it.
pub(super) fn container_name(scheme: &MacScheme) -> String {
    scheme
        .container
        .path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| scheme.container.name())
}

/// Runs `xcodebuild` for `scheme`, sending each line it prints, and says
/// whether it built. It blocks until the build ends.
fn run_build(
    tool: &Path,
    developer: &Path,
    scheme: &MacScheme,
    child: &Mutex<Option<Child>>,
    messages: &tokio::sync::mpsc::UnboundedSender<Message>,
) -> Result<bool, String> {
    let derived = derived_data(&derived_root(), &scheme.container);
    let arguments = build_arguments(&scheme.container, &scheme.scheme, &derived);
    let _ = messages.send(Message::Line(format!("xcodebuild {}", arguments.join(" "))));
    let mut spawned = Command::new(tool)
        .args(&arguments)
        .env("DEVELOPER_DIR", developer)
        // Lines come as they are written, not when a buffer fills.
        .env("NSUnbufferedIO", "YES")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| error.to_string())?;
    let streams: [Option<Box<dyn std::io::Read + Send>>; 2] = [
        spawned
            .stdout
            .take()
            .map(|out| Box::new(out) as Box<dyn std::io::Read + Send>),
        spawned
            .stderr
            .take()
            .map(|err| Box::new(err) as Box<dyn std::io::Read + Send>),
    ];
    let readers: Vec<std::thread::JoinHandle<()>> = streams
        .into_iter()
        .flatten()
        .map(|stream| {
            let messages = messages.clone();
            std::thread::spawn(move || {
                for line in BufReader::new(stream).lines().map_while(Result::ok) {
                    if messages.send(Message::Line(line)).is_err() {
                        break;
                    }
                }
            })
        })
        .collect();
    if let Ok(mut held) = child.lock() {
        *held = Some(spawned);
    }
    for reader in readers {
        let _ = reader.join();
    }
    let status = child
        .lock()
        .ok()
        .and_then(|mut held| held.take())
        .and_then(|mut child| child.wait().ok());
    Ok(status.is_some_and(|status| status.success()))
}
