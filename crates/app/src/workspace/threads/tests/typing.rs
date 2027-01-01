//! What the user typed or attached is in one place at any time: in the composer, on its
//! way, or kept for where it was typed. It is never lost, and never sent twice.

use gpui_kit::{Entity, EntityInputHandler as _, Focusable as _, Modifiers, VisualTestContext};
use serde_json::{Value, json};
use tern_backend::{ConnectionStatus, RecordedSaid};
use tern_composer::attachments;
use tern_composer_view::card::Host as _;
use tern_composer_view::intake::{self, Host as _};
use tern_connections::servers::ServerKey;
use tern_conversation_view::approvals::Host as _;
use tern_conversation_view::question_banner::Host as _;
use tern_conversation_view::queue::Host as _;
use tern_conversation_view::turns::Host as _;
use tern_core::Shell;
use tern_core::command::Attempt;
use tern_protocol::command::{started_subagent_message, started_subagent_thread};
use tern_protocol::ids::{MessageId, ProjectId, RunId, RuntimeRequestId};
use tern_protocol::thread::ApprovalDecision;

use super::*;
use crate::thread_view::ThreadView;

mod answers;
mod composing;
mod drafts;
mod messages;
mod streams;

const OTHER: &str = "ws://other.invalid";
const REFUSED: &str = "the server said no";

fn run(test: &str) {
    test_support::run_in_scratch(&format!("{}::{test}", module_path!()));
}

fn id(id: &str) -> ThreadId {
    ThreadId(id.into())
}

fn server(key: &str) -> ServerKey {
    ServerKey(key.into())
}

/// The window, with what its server was sent.
struct Desk<'a> {
    workspace: Entity<Workspace>,
    sent: Box<dyn FnMut() -> Vec<RecordedSaid>>,
    cx: &'a mut VisualTestContext,
}

/// A message that went to the server.
#[derive(Debug, PartialEq)]
struct Said {
    /// The thread it goes to, or the one it starts.
    thread: ThreadId,
    message: MessageId,
    text: String,
    files: Vec<String>,
    /// The approvals that are declined first.
    declines: Vec<RuntimeRequestId>,
}

/// Has the window's server run Codex and fork side chats, and gives what it is sent from now
/// on.
fn serve(
    this: &mut Workspace,
    cx: &mut Context<Workspace>,
) -> Box<dyn FnMut() -> Vec<RecordedSaid>> {
    let (backend, sent) = Backend::record_said();
    this.answer_by(backend);
    let config = json!({
        "providers": [{
            "instanceId": "codex", "displayName": "Codex", "driver": "codex",
            "enabled": true, "installed": true, "status": "ready",
            "models": [{ "slug": "fake-model", "name": "fake-model" }],
        }],
        "environment": {
            "environmentId": "home", "capabilities": { "sideChats": true },
        },
    });
    let config = serde_json::from_value(config).unwrap();
    receive(this, Event::Config(config), cx);
    Box::new(sent)
}

/// Opens `a` on a server that takes what it is sent.
fn desk(cx: &mut TestAppContext) -> Desk<'_> {
    let (workspace, cx) = open_window(cx);
    let sent = workspace.update(cx, |this, cx| {
        let sent = serve(this, cx);
        this.select(Some(id("a")), cx);
        sent
    });
    let mut desk = Desk {
        workspace,
        sent,
        cx,
    };
    desk.draw();
    desk
}

impl Desk<'_> {
    fn update<R>(
        &mut self,
        update: impl FnOnce(&mut Workspace, &mut Context<Workspace>) -> R,
    ) -> R {
        let updated = self.workspace.update(self.cx, update);
        self.cx.run_until_parked();
        updated
    }

    fn draw(&mut self) {
        self.cx.run_until_parked();
        self.cx.update(|window, cx| window.draw(cx).clear(cx));
        self.cx.run_until_parked();
    }

    fn main(&mut self) -> Entity<ThreadView> {
        self.workspace
            .read_with(self.cx, |this, _| this.stage.conversations.main.clone())
    }

    fn beside(&mut self) -> Entity<ThreadView> {
        self.workspace
            .read_with(self.cx, |this, _| this.stage.conversations.beside.clone())
    }

    /// Has the server send this of the thread, all in one batch.
    fn hears(&mut self, thread: &str, items: impl IntoIterator<Item = Value>) {
        let items: Vec<_> = items
            .into_iter()
            .map(|item| serde_json::from_value(item).unwrap())
            .collect();
        self.update(|this, cx| {
            for item in items {
                receive(this, Event::Thread(id(thread), item), cx);
            }
            // As a batch of a server's events ends.
            for view in this.stage.conversations.views() {
                view.update(cx, |view, cx| view.flush_rows(cx));
            }
            this.show(cx);
        });
        self.draw();
    }

    /// Has the connection drop and come back, up to where the thread is sent again.
    fn reconnect(&mut self) {
        self.update(|this, cx| {
            for status in [
                ConnectionStatus::Disconnected("gone".into()),
                ConnectionStatus::Connecting,
                ConnectionStatus::Connected,
            ] {
                receive(this, Event::Status(status), cx);
            }
        });
        self.draw();
    }

    /// Has the composer of `view` hold `text`, as the user types it.
    fn type_in(&mut self, view: &Entity<ThreadView>, text: &str) {
        self.draw();
        self.cx.update(|window, cx| {
            let field = view.read(cx).field().clone();
            field.update(cx, |field, cx| {
                let all = 0..field.value().encode_utf16().count();
                field.replace_text_in_range(Some(all), text, window, cx);
            });
        });
        self.draw();
    }

    /// Attaches a file whose bytes are read, with a preview if it is a picture.
    fn attach(&mut self, view: &Entity<ThreadView>, name: &str) {
        let bytes = if name.ends_with(".png") {
            png()
        } else {
            name.as_bytes().to_vec()
        };
        let file = self.begin_file(view, name);
        let preview = intake::preview(&bytes);
        view.update(self.cx, |view, _| {
            let read = attachments::attach(name, bytes);
            view.attachments().finish(&file, read, preview);
        });
        self.draw();
    }

    /// Attaches a file that is still read, and gives its id.
    fn begin_file(&mut self, view: &Entity<ThreadView>, name: &str) -> String {
        let begun = view.update(self.cx, |view, cx| {
            cx.notify();
            view.attachments().begin(name, false).id.clone()
        });
        self.draw();
        begun
    }

    /// Presses the send button of `view`, `alternate` with the key that sends the other way.
    fn press(&mut self, view: &Entity<ThreadView>, alternate: bool) {
        self.draw();
        let modifiers = primary(alternate);
        self.cx.update(|window, cx| {
            view.update(cx, |view, cx| view.send_clicked(modifiers, window, cx));
        });
        self.cx.run_until_parked();
    }

    /// What the composer of `view` holds: its text and the names of its files, with whether
    /// each has a preview.
    fn holds(&mut self, view: &Entity<ThreadView>) -> (String, Vec<(String, bool)>) {
        view.update(self.cx, |view, cx| {
            let files = view.attachments().items().iter();
            let files = files.map(|file| (file.name.clone(), file.preview.is_some()));
            let files = files.collect();
            (view.typed(cx), files)
        })
    }

    /// The same, of one that was drawn since.
    fn shows(&mut self, view: &Entity<ThreadView>) -> (String, Vec<(String, bool)>) {
        self.draw();
        let holds = self.holds(view);
        let shown = self
            .cx
            .read(|cx| view.read(cx).field().read(cx).value().to_string());
        assert_eq!(shown, holds.0, "the field shows what the composer holds");
        holds
    }

    /// Has the server list the side chat that is on its way, which opens it, and gives it.
    fn list_side_chat(&mut self) -> ThreadId {
        self.update(|this, cx| {
            let side = this.state.starting_side_chat().unwrap().clone();
            let row = test_support::thread(&side.0);
            this.change_shell(|shell| shell.threads.push(row), cx);
            side
        })
    }

    fn failure(&mut self, view: &Entity<ThreadView>) -> Option<String> {
        view.read_with(self.cx, |view, cx| {
            view.failure(cx).map(|(_, reason)| reason)
        })
    }

    /// What the composer says about its files above its card.
    fn attach_error(&mut self, view: &Entity<ThreadView>) -> Option<String> {
        view.read_with(self.cx, |view, _| view.attach_error().map(str::to_owned))
    }

    /// The messages that went to the server since the last call.
    fn said(&mut self) -> Vec<Said> {
        self.cx.run_until_parked();
        let sent = (self.sent)().into_iter();
        sent.filter_map(said).collect()
    }

    /// The one that did.
    #[track_caller]
    fn said_once(&mut self) -> Said {
        let mut said = self.said();
        assert_eq!(said.len(), 1, "{said:?}");
        said.remove(0)
    }

    /// Has the server on screen refuse what was `said`.
    fn refuse(&mut self, said: &Said) {
        let from = self.update(|this, _| this.servers().active_key().unwrap().clone());
        self.refuse_from(&from, said);
    }

    fn refuse_from(&mut self, from: &ServerKey, said: &Said) {
        let refused = Event::SendFailed(
            said.message.clone(),
            said.thread.clone(),
            REFUSED.to_owned().into(),
        );
        self.update(|this, cx| this.receive(from, refused, cx));
    }
}

fn said(sent: RecordedSaid) -> Option<Said> {
    match sent {
        RecordedSaid::Dispatch {
            command:
                Command::MessageDispatch {
                    thread_id: thread,
                    message_id: message,
                    text,
                    ..
                },
            before,
            files,
        } => {
            let declines = before.into_iter().map(|before| match before {
                Command::RuntimeRequestRespond {
                    request_id,
                    decision: Some(ApprovalDecision::Decline),
                    ..
                } => request_id,
                other => panic!("only declines go before a message, not {other:?}"),
            });
            Some(Said {
                thread,
                message,
                text,
                files,
                declines: declines.collect(),
            })
        }
        RecordedSaid::Dispatch {
            command: Command::SubagentStart {
                command_id, text, ..
            },
            files,
            ..
        } => Some(Said {
            thread: started_subagent_thread(&command_id),
            message: started_subagent_message(&command_id),
            text,
            files,
            declines: Vec::new(),
        }),
        RecordedSaid::Launch { launch, files } => Some(Said {
            thread: launch.thread_id,
            message: launch.initial_message.message_id,
            text: launch.initial_message.text,
            files,
            declines: Vec::new(),
        }),
        RecordedSaid::Dispatch { .. } | RecordedSaid::Answer { .. } => None,
    }
}

fn png() -> Vec<u8> {
    let mut png = std::io::Cursor::new(Vec::new());
    image::RgbImage::new(2, 2)
        .write_to(&mut png, image::ImageFormat::Png)
        .unwrap();
    png.into_inner()
}

/// The modifier that sends the other way, if it is held.
fn primary(held: bool) -> Modifiers {
    Modifiers {
        control: held && cfg!(not(target_os = "macos")),
        platform: held && cfg!(target_os = "macos"),
        ..Modifiers::default()
    }
}

/// What the server has of a thread, in short.
#[derive(Default)]
struct Told {
    /// Each run by its id and status, with the text of the message that started it.
    runs: Vec<(&'static str, &'static str, &'static str)>,
    /// The approvals that wait, and whether an answer still reaches the provider.
    approvals: Vec<(&'static str, bool)>,
    /// The questions of each request that wait.
    questions: Vec<(&'static str, Vec<Value>)>,
}

/// The snapshot of `thread` that says so.
fn snapshot(thread: &str, told: &Told) -> Value {
    let runs: Vec<_> = (1..)
        .zip(&told.runs)
        .map(|(ordinal, (run, status, _))| run_of(run, ordinal, status))
        .collect();
    let messages: Vec<_> = (told.runs.iter())
        .map(|(run, _, text)| {
            json!({ "id": format!("message-{run}"), "runId": run, "role": "user", "text": text })
        })
        .collect();
    let request = |request: &str, kind: &str, live: bool| {
        let live = if live { "live" } else { "not_resumable" };
        json!({
            "id": request, "kind": kind, "status": "pending",
            "responseCapability": { "type": live },
        })
    };
    let approvals = (told.approvals.iter()).map(|(name, live)| request(name, "command", *live));
    let asked = (told.questions.iter()).map(|(name, _)| request(name, "user_input", true));
    let items: Vec<_> = (1..)
        .zip(&told.questions)
        .map(|(ordinal, (request, questions))| {
            json!({
                "id": format!("item-{request}"), "threadId": thread, "runId": null,
                "nodeId": null, "ordinal": ordinal, "status": "waiting",
                "type": "user_input_request", "requestId": request, "questions": questions,
            })
        })
        .collect();
    json!({
        "kind": "snapshot", "snapshotSequence": 0,
        "projection": {
            "thread": { "id": thread }, "runs": runs, "messages": messages,
            "attempts": [], "runtimeRequests": approvals.chain(asked).collect::<Vec<_>>(),
            "turnItems": items, "visibleTurnItems": [],
        },
    })
}

fn run_of(run: &str, ordinal: u64, status: &str) -> Value {
    json!({
        "id": run, "ordinal": ordinal, "status": status,
        "userMessageId": format!("message-{run}"),
    })
}

/// The change number `sequence` of the thread `a`: its run `run` has this `status` now.
fn run_updated(sequence: u64, run: &str, ordinal: u64, status: &str) -> Value {
    json!({ "kind": "event", "sequence": sequence, "event": {
        "threadId": "a", "type": "run.updated", "payload": run_of(run, ordinal, status),
    }})
}

/// The run `run` under way, with `queued` waiting behind it.
fn queue(queued: &[(&'static str, &'static str)]) -> Told {
    let queued = queued.iter().map(|(run, text)| (*run, "queued", *text));
    Told {
        runs: [("run", "running", "Go")]
            .into_iter()
            .chain(queued)
            .collect(),
        ..Told::default()
    }
}

/// Has the composer of `view` hold the queued message that starts `run`, to edit it.
fn begin_edit(desk: &mut Desk<'_>, view: &Entity<ThreadView>, run: &str) {
    desk.draw();
    desk.cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.begin_queued_edit(RunId(run.into()), window, cx)
        });
    });
}

/// A question with the options `yes` and `no`, that takes a typed answer too.
fn question(name: &str) -> Value {
    let option = |label: &str| json!({ "label": label, "description": "" });
    json!({
        "id": name, "header": name, "question": format!("{name}?"),
        "options": [option("yes"), option("no")], "required": true,
    })
}

/// The files `names` as [`Desk::holds`] gives them.
fn files(names: &[&str]) -> Vec<(String, bool)> {
    let names = names.iter();
    names
        .map(|name| (name.to_string(), name.ends_with(".png")))
        .collect()
}
