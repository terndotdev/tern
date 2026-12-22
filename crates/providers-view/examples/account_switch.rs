//! The question before a thread moves to another Google account or Codex home,
//! on a fake server: `cargo run -p tern-providers-view --example account_switch`.
//!
//! The thread's last message ran on the account at the top. Pick another one:
//! a change of Google account or Codex home asks first, and any other moves at
//! once. With the server disconnected, a change that has to be asked cannot be
//! verified and says so.

use gpui_kit::component::button::Button;
use gpui_kit::component::{ActiveTheme as _, Theme, h_flex, v_flex};
use gpui_kit::*;
use serde_json::json;
use tern_protocol::server::ServerConfig;
use tern_protocol::thread::ThreadProjection;
use tern_providers::account_switch::{Pick, Unverified};
use tern_providers::models::{self, ModelChoice};
use tern_providers_view::account_switch;
use tern_providers_view::text::t;
use tern_ui::text;

/// The window's content: the accounts of a fake server and the thread's.
struct Example {
    config: ServerConfig,
    models: Vec<ModelChoice>,
    /// The account that ran the thread's last message.
    ran: ModelChoice,
    conversation: ThreadProjection,
    connected: bool,
    notice: Option<&'static str>,
}

impl Example {
    fn new() -> serde_json::Result<Option<Self>> {
        let config = config()?;
        let models = models::choices(&config);
        let Some(ran) = models.first().cloned() else {
            return Ok(None);
        };
        Ok(Some(Self {
            conversation: conversation(&ran.instance_id)?,
            ran,
            config,
            models,
            connected: true,
            notice: None,
        }))
    }

    /// Runs the thread's last message on `choice`'s account.
    fn move_to(&mut self, choice: &ModelChoice) {
        for thread in &mut self.conversation.provider_threads {
            thread.provider_instance_id = Some(choice.instance_id.clone());
        }
        self.ran = choice.clone();
    }

    fn pick(&mut self, choice: &ModelChoice, window: &mut Window, cx: &mut Context<Self>) {
        self.notice = None;
        let selection = self.ran.selection();
        let pick = Pick {
            choice,
            selection: Some(&selection),
            conversation: Some(&self.conversation),
            config: Some(&self.config),
            models: &self.models,
            connected: self.connected,
        };
        let switch = if pick.needs_check() {
            pick.switch()
        } else {
            Ok(None)
        };
        match switch {
            Ok(None) => self.move_to(choice),
            Ok(Some(_)) => {
                let (example, picked) = (cx.weak_entity(), choice.clone());
                account_switch::confirm(
                    choice,
                    move |cx| {
                        let _ = example.update(cx, |example, cx| {
                            example.move_to(&picked);
                            cx.notify();
                        });
                    },
                    window,
                    cx,
                );
            }
            Err(Unverified) => self.notice = Some(t(cx).account_switch.retry),
        }
        cx.notify();
    }
}

impl Render for Example {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let accounts = self.models.iter().enumerate().map(|(index, choice)| {
            let picked = choice.clone();
            Button::new(index)
                .label(choice.provider.clone())
                .on_click(cx.listener(move |this, _, window, cx| this.pick(&picked, window, cx)))
        });
        let connection = if self.connected {
            "Disconnect"
        } else {
            "Connect"
        };
        v_flex()
            .size_full()
            .p_6()
            .gap_4()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(self.ran.provider.clone())
            .child(h_flex().gap_2().children(accounts))
            .child(
                h_flex().child(
                    Button::new("connection")
                        .label(connection)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.connected = !this.connected;
                            cx.notify();
                        })),
                ),
            )
            .children(self.notice)
    }
}

/// Two Google accounts, Codex and a second Codex account in a home of its own.
fn config() -> serde_json::Result<ServerConfig> {
    let providers = [
        ("personal", "Google (personal)", "antigravity"),
        ("work", "Google (work)", "antigravity"),
        ("codex", "Codex", "codex"),
        ("side", "Codex (side)", "codex"),
    ]
    .map(|(id, name, driver)| {
        json!({
            "instanceId": id, "displayName": name, "driver": driver, "enabled": true,
            "installed": true, "status": "ready",
            "models": [{ "slug": "model", "name": "Model" }],
        })
    });
    serde_json::from_value(json!({
        "providers": providers,
        "settings": { "providerInstances": {
            "side": { "driver": "codex", "config": { "setupMode": "shadow" } },
        } },
    }))
}

/// A thread whose one message ran on `instance`.
fn conversation(instance: &str) -> serde_json::Result<ThreadProjection> {
    serde_json::from_value(json!({
        "thread": { "id": "thread", "activeProviderThreadId": "main" },
        "providerThreads": [{
            "id": "main", "appThreadId": "thread", "providerInstanceId": instance,
            "firstRunOrdinal": 1,
        }],
        "runs": [{
            "id": "run", "ordinal": 1, "userMessageId": "message", "status": "completed",
            "providerThreadId": "main",
        }],
        "messages": [], "runtimeRequests": [], "attempts": [], "turnItems": [],
        "visibleTurnItems": [],
    }))
}

fn main() {
    gpui_kit::application()
        .with_assets(tern_ui::assets::AppAssets)
        .run(|cx| {
            gpui_kit::init(cx);
            cx.set_global(text::SystemLocale(text::system_locale()));
            cx.set_global(text::ChosenLocale(None));
            let example = match Example::new() {
                Ok(Some(example)) => example,
                Ok(None) => {
                    eprintln!("The fake server offers no models. Add one to `config`.");
                    std::process::exit(1);
                }
                Err(error) => {
                    eprintln!("The fake server's data could not be read. {error}");
                    std::process::exit(1);
                }
            };
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(680.), px(420.)),
                    cx,
                ))),
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, |window, cx| {
                tern_ui::theme::install(cx);
                Theme::sync_system_appearance(Some(window), cx);
                cx.new(|_| example)
            })
            .unwrap_or_else(|error| {
                eprintln!(
                    "Could not open the example window. Check your display and try again. {error}"
                );
                std::process::exit(1);
            });
            cx.activate(true);
        });
}
