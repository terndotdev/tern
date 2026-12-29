//! A browser tab that a program works, for `scripts/measure-sign-ins.mjs` to
//! see what the tab does with a page (docs/browser-sign-in.md): the tab of the
//! app, over the platform's web view with all that tern sets on it. It reads a
//! request a line from its standard input, as JSON, and answers each on its
//! standard output. It ends when its input does, as tern does when it quits.
//!
//! `cargo run -p tern-preview-view --example browser_probe -- [--keep] [--trust <PEM>]`
//!
//! - Without `--keep` its pages store nothing, and its window never shows.
//!   Only macOS can do that. With it they store where a tab of an app of this
//!   name does, and the window shows. On macOS that is the person's own
//!   Library, whatever `HOME` says, so pass it where nothing is to be kept
//!   safe, such as a CI runner.
//! - `--trust` lets pages of `localhost` and `127.0.0.1` load that are signed
//!   by themselves, which tern has no way to do. WebView2 takes that from its
//!   environment instead (`WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS`).

mod engine;

use std::io::{BufRead as _, Write as _};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use gpui_kit::component::Theme;
use gpui_kit::*;
use serde::Deserialize;
use serde_json::{Value, json};
use tern_preview::address::Target;
use tern_preview_view::host::{self, Shows};
use tern_preview_view::panel::{AgentUse, PreviewPanel};
use tern_protocol::preview_automation::{Action, Button, Readiness, Target as Place};
use tern_ui::text;
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

/// How long a request may take. The program gives up on none sooner.
const LIMIT: Duration = Duration::from_secs(15);

struct Options {
    keep: bool,
    trust: Option<PathBuf>,
}

impl Options {
    fn read() -> Result<Self, String> {
        let mut options = Self {
            keep: false,
            trust: None,
        };
        let mut args = std::env::args().skip(1);
        while let Some(arg) = args.next() {
            match arg.as_str() {
                "--keep" => options.keep = true,
                "--trust" => {
                    options.trust = Some(args.next().ok_or("--trust needs a file.")?.into());
                }
                other => return Err(format!("{other} is not an option.")),
            }
        }
        // The pages tern opens without storage draw nowhere on Linux, and
        // load no address on Windows.
        if !options.keep && !cfg!(target_os = "macos") {
            return Err("Pass --keep: only macOS has a tab that stores nothing.".to_owned());
        }
        Ok(options)
    }
}

#[derive(Deserialize)]
struct Request {
    id: u64,
    #[serde(flatten)]
    asked: Asked,
}

#[derive(Deserialize)]
#[serde(tag = "do", rename_all = "camelCase")]
enum Asked {
    /// Loads `url`, and answers once it did.
    Open { url: String },
    /// Presses what `locator` finds, as an agent does.
    Press { locator: String },
    /// Answers the value of `script`.
    Evaluate { script: String },
    /// Answers where the tab is, and why its page did not load.
    State,
    /// Closes the tab and opens an empty one.
    NewTab,
}

struct Probe {
    panel: Entity<PreviewPanel>,
    /// Else a tab that does not show gives up its page after a minute.
    _in_use: AgentUse,
}

impl Probe {
    fn new(options: &Options, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let keep = options.keep;
        let panel = cx.new(|cx| {
            let mut panel = if keep {
                PreviewPanel::new(window, cx)
            } else {
                let (events, receiver) = unbounded_channel();
                let host = host::open(window, cx, events, Shows::Unseen);
                PreviewPanel::with_view(host.web_view, host.page, receiver, window, cx)
            };
            panel.set_shown(true, cx);
            panel
        });
        engine::prepare_tab(options.trust.as_deref());
        let in_use = panel.update(cx, |panel, cx| panel.agent_use(window, cx));
        Self {
            panel,
            _in_use: in_use,
        }
    }

    fn start(
        &mut self,
        asked: Asked,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Task<Result<Value, String>> {
        let deadline = Instant::now() + LIMIT;
        self.panel.update(cx, |panel, cx| match asked {
            Asked::Open { url } => {
                let target = Some(Target::Web(url));
                let loaded = panel.agent_navigate(target, Readiness::Load, deadline, window, cx);
                cx.background_spawn(async move { loaded.await.map(|()| Value::Null) })
            }
            Asked::Press { locator } => {
                let press = Action::Click {
                    target: Place::Locator { locator },
                    button: Button::Left,
                    count: 1,
                };
                let pressed = panel.agent_act(press, deadline, cx);
                cx.background_spawn(async move { pressed.await.map(|_| Value::Null) })
            }
            Asked::Evaluate { script } => panel.agent_evaluate(script, true, deadline, cx),
            Asked::State => {
                let state = panel.state();
                Task::ready(Ok(json!({
                    "url": state.url,
                    "title": state.title,
                    "failed": state.load_error.map(|error| error.description),
                })))
            }
            Asked::NewTab => Task::ready(Err("The window opens a tab.".to_owned())),
        })
    }
}

impl Render for Probe {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(self.panel.clone())
    }
}

/// Reads the requests on a thread of its own, so waiting for one holds up
/// nothing. The channel closes when the input ends.
fn requests() -> UnboundedReceiver<Request> {
    let (sender, receiver) = unbounded_channel();
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines() {
            let Ok(line) = line else { break };
            match serde_json::from_str(&line) {
                Ok(request) => {
                    if sender.send(request).is_err() {
                        break;
                    }
                }
                Err(error) => eprintln!("Not a request: {error}"),
            }
        }
    });
    receiver
}

fn say(value: &Value) {
    // Nobody reads any more once the program that started this is gone, and
    // then the input ends too.
    let _ = writeln!(std::io::stdout().lock(), "{value}");
}

fn main() {
    let options = Options::read().unwrap_or_else(|error| {
        eprintln!("{error}");
        std::process::exit(2);
    });
    let mut requests = requests();
    let app = gpui_kit::application().with_assets(tern_ui::assets::AppAssets);
    let app = if options.keep {
        app
    } else {
        // Without a Dock icon either.
        app.with_windowing(WindowingRequest::Headless)
    };
    app.run(move |cx| {
        gpui_kit::init(cx);
        cx.set_global(text::SystemLocale(text::system_locale()));
        cx.set_global(text::ChosenLocale(None));
        tern_preview_view::panel::init(cx);
        engine::prepare(options.trust.is_some());
        let shows = options.keep;
        let window_options = WindowOptions {
            window_bounds: Some(WindowBounds::centered(None, size(px(1000.), px(800.)), cx)),
            focus: shows,
            show: shows,
            ..Default::default()
        };
        let opened = gpui_kit::open_window(window_options, cx, |window, cx| {
            tern_ui::theme::install(cx);
            Theme::sync_system_appearance(Some(window), cx);
            cx.new(|cx| Probe::new(&options, window, cx))
        });
        let (window, probe) = opened.unwrap_or_else(|error| {
            eprintln!("Could not open the window. Check your display and try again. {error}");
            std::process::exit(1);
        });
        if shows {
            cx.activate(true);
        }
        cx.spawn(async move |cx| {
            say(&json!({ "ready": true, "engine": engine::version() }));
            while let Some(Request { id, asked }) = requests.recv().await {
                let started = window.update(cx, |_, window, cx| {
                    probe.update(cx, |probe, cx| {
                        if matches!(asked, Asked::NewTab) {
                            *probe = Probe::new(&options, window, cx);
                            cx.notify();
                            return Task::ready(Ok(Value::Null));
                        }
                        probe.start(asked, window, cx)
                    })
                });
                let answer = match started {
                    Ok(answer) => answer.await,
                    Err(error) => Err(error.to_string()),
                };
                say(&match answer {
                    Ok(value) => json!({ "id": id, "ok": value }),
                    Err(error) => json!({ "id": id, "error": error }),
                });
            }
            cx.update(|cx| cx.quit());
        })
        .detach();
    });
}
