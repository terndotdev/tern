//! Where the messages on their way are, and what they held, until their server has them.

use tern_composer::command::send_message;
use tern_composer::composer_attachments::ComposerAttachments;
use tern_composer::dispatch::DispatchMode;
use tern_composer::drafts::Draft;
use tern_conversation::outbox::Intent;
use tern_core::command::new_id;
use tern_protocol::command::Command;
use tern_protocol::ids::{CommandId, MessageId, ThreadId};
use tern_providers::setup::Progress;

use super::super::super::{
    ClaudeSetupChange, Compose, DraftPlace, File, HeldBack, Leaves, Pane, PictureId, Reply,
    SubagentChange, TalkChange, ToSend,
};
use super::beside::{id, select, window};
use super::drafts::{text, with_file};
use super::*;

/// A message that left its composer.
pub(super) struct Went {
    /// What it goes by, unless that starts a thread.
    command: Option<CommandId>,
    thread: ThreadId,
    pub(super) message: MessageId,
}

impl Window {
    /// Has `held` leave the composer of `pane` as a message.
    pub(super) fn sends_held(&mut self, pane: Pane, held: Draft<File>) -> Went {
        let place = self.state.talk(pane).place.unwrap();
        let (text, attachments) =
            ComposerAttachments::from_items(held.attachments.clone()).outgoing(&held.text);
        let went = Went {
            command: (!matches!(place, DraftPlace::New(_))).then(new_id),
            thread: match &place {
                DraftPlace::Thread(thread) => thread.clone(),
                DraftPlace::New(_) | DraftPlace::NewSubagent(_) => ThreadId(new_id().0),
            },
            message: MessageId(new_id().0),
        };
        let message = Leaves {
            place,
            thread: went.thread.clone(),
            message: went.message.clone(),
            text,
            attachments,
            intent: Intent::Turn,
            command: went.command.clone(),
            time: self.time(),
        };
        let sent = TalkChange::Sent {
            pane,
            typed: held,
            message: Box::new(message),
        };
        self.take(Input::Talk(sent));
        went
    }

    /// The messages that the conversation in `pane` shows on their way.
    fn on_its_way(&self, pane: Pane) -> Vec<(MessageId, String)> {
        let sending = self.talk_shown(pane).sending;
        let sent = sending.shown().chain(sending.queued());
        sent.map(|sent| (sent.message.clone(), sent.text.clone()))
            .collect()
    }

    /// Has the server refuse `message`, and gives what comes back to the composer in `pane`,
    /// which has `room` for it.
    #[track_caller]
    fn refuses(&mut self, message: &MessageId, pane: Pane, room: bool) -> Option<Draft<File>> {
        let out = self.take(Input::MessageRefused(message.clone()));
        assert!(
            matches!(out.reply, Some(Reply::TakenBack(_))),
            "it is known"
        );
        let back = out.effects.iter();
        let mut back = back.filter(|effect| matches!(effect, Effect::DraftBack(of) if *of == pane));
        back.next()?;
        let out = self.take(Input::Talk(TalkChange::BringBack { pane, room }));
        let mut effects = out.effects.into_iter();
        let Effect::Compose(Compose { text, files, .. }) = effects.next()? else {
            panic!("the composer gets it");
        };
        Some(Draft {
            text: text.unwrap(),
            attachments: files.unwrap(),
        })
    }

    /// Takes in that `server` has the message that `went`.
    fn server_has(&mut self, server: ServerId, went: &Went) {
        self.take(match went.command.clone() {
            Some(command) => Input::CommandAnswered {
                server,
                command,
                taken: Some(9),
            },
            None => Input::Launched {
                server,
                thread: went.thread.clone(),
            },
        });
    }
}

const MAIN: Pane = Pane::Main;
const BESIDE: Pane = Pane::Beside;

#[test]
fn a_message_shows_until_the_server_s_copy_does() {
    let (mut window, server) = window();
    let went = window.sends_held(MAIN, with_file("Look", "shot.png"));
    let shown = [(went.message.clone(), "Look".to_owned())];
    assert_eq!(window.on_its_way(MAIN), shown);
    let [(_, preview)] = &window.talk_shown(MAIN).previews[..] else {
        panic!("its picture shows");
    };
    assert_eq!(window.state.pictures(), preview.iter().copied().collect());

    // The server has it, so nothing is kept to give back, and it shows until its copy does.
    window.server_has(server, &went);
    assert!(window.state.pictures().is_empty());
    assert_eq!(window.on_its_way(MAIN), shown);
    let echoed = vec![went.message.clone()];
    window.take(Input::Talk(TalkChange::Echoed(echoed)));
    assert_eq!(window.on_its_way(MAIN), []);
    let refused = window.take(Input::MessageRefused(went.message));
    assert!(refused.reply.is_none());

    // One that the server has is let go of as the user leaves its thread.
    let went = window.sends_held(MAIN, text("More"));
    window.server_has(server, &went);
    window.goes_with("b", text(""));
    window.goes_with("a", text(""));
    assert_eq!(window.on_its_way(MAIN), []);
}

#[test]
fn a_message_that_did_not_go_is_back_where_it_was_typed_wherever_the_user_is() {
    let held = with_file("Look", "shot.png");
    // At its composer, which has room or not.
    for room in [true, false] {
        let (mut window, _) = window();
        let went = window.sends_held(MAIN, held.clone());
        let back = window.refuses(&went.message, MAIN, room);
        assert_eq!(back, room.then(|| held.clone()));
        assert_eq!(window.on_its_way(MAIN), []);
        assert!(window.state.pictures().is_empty());
    }
    // In another thread, and on another server.
    let (mut window, _) = window();
    let went = window.sends_held(MAIN, held.clone());
    window.goes_with("b", text(""));
    let refused = window.take(Input::MessageRefused(went.message));
    assert!(matches!(refused.reply, Some(Reply::TakenBack(None))));
    assert!(refused.effects.is_empty());
    assert_eq!(window.goes_with("a", text("")), held);

    let went = window.sends_held(MAIN, held.clone());
    window.take(Input::ServerLeft);
    window.turned(MAIN, Some(DraftPlace::Thread(id("a"))), text(""));
    window.take(Input::MessageRefused(went.message));
    window.take(Input::ServerShown(key(HOME)));
    window.take(select("a"));
    assert_eq!(window.turned(MAIN, None, text("")), held);
}

#[test]
fn a_new_subagent_shows_its_message_until_it_gives_it_back() {
    let (mut window, _) = window();
    window.take(Input::Subagents(SubagentChange::OpenNew));
    let went = window.sends_held(BESIDE, text("Look"));
    let shown = [(went.message.clone(), "Look".to_owned())];
    assert_eq!(window.on_its_way(BESIDE), shown);
    let back = window.refuses(&went.message, BESIDE, true);
    assert_eq!(back, Some(text("Look")));
    assert_eq!(window.state.on_screen.talks().of(BESIDE).launching, None);
}

#[test]
fn a_new_thread_shows_its_message_until_it_opens_or_gives_it_back() {
    let (mut window, server) = window();
    window.take(new_thread("project"));
    let place = window.state.talk(MAIN).place;
    let held = with_file("Look", "shot.png");
    let went = window.sends_held(MAIN, held.clone());
    let shown = |went: &Went| [(went.message.clone(), "Look".to_owned())];
    assert_eq!(window.on_its_way(MAIN), shown(&went));
    let back = window.refuses(&went.message, MAIN, true);
    assert_eq!(back, Some(held.clone()));
    assert_eq!(window.on_its_way(MAIN), []);
    assert_eq!(window.state.on_screen.talks().of(MAIN).launching, None);

    // Begun again, it no longer shows what it sent, which still comes back there.
    let went = window.sends_held(MAIN, held.clone());
    window.take(new_thread("project"));
    assert_eq!(window.on_its_way(MAIN), []);
    let back = window.refuses(&went.message, MAIN, true);
    assert_eq!(back, Some(held.clone()));

    // Its message goes along as the thread opens.
    let went = window.sends_held(MAIN, held);
    window.server_has(server, &went);
    window.take(Input::Select(Some(went.thread.clone())));
    window.turned(MAIN, place, text(""));
    assert_eq!(window.on_its_way(MAIN), shown(&went));
}

/// The server says how far the install of the SDK is.
fn sdk(window: &mut Window, server: ServerId, phase: Value) -> Out {
    window.take(Input::ProviderSetup {
        server,
        instance: "codex".into(),
        progress: Progress::Install(serde_json::from_value(phase).unwrap()),
    })
}

/// A window whose server lacks the SDK of its one provider, which Claude has.
fn window_without_sdk() -> (Window, ServerId) {
    let (mut window, home) = window();
    window.config(
        home,
        json!({ "providers": [{
            "instanceId": "codex", "driver": "claudeAgent", "enabled": true, "installed": true,
            "setup": { "canAuthenticate": true, "canInstall": true },
            "status": "ready", "models": [{ "slug": "fake-model", "name": "Fake" }],
        }] }),
    );
    sdk(&mut window, home, json!({ "phase": "idle" }));
    (window, home)
}

/// Has the message that `went` from the composer of a thread go on.
pub(super) fn goes(window: &mut Window, went: &Went) -> Out {
    let mut command = send_message(went.thread.clone(), "Look", false, DispatchMode::Auto).unwrap();
    let Command::MessageDispatch { message_id, .. } = &mut command else {
        unreachable!("a message goes as a message dispatch");
    };
    *message_id = went.message.clone();
    let send = ToSend::Message {
        command: Box::new(command),
        attachments: Vec::new(),
        before: Vec::new(),
    };
    window.take(Input::Talk(TalkChange::Goes(send)))
}

#[test]
fn a_message_that_waits_for_the_sdk_shows_and_goes_or_comes_back_once() {
    let sends = |out: &Out| {
        let requests = out.requests.iter();
        requests
            .filter(|request| matches!(request, Request::Send { .. }))
            .count()
    };
    let (mut window, home) = window_without_sdk();
    let held = with_file("Look", "shot.png");
    let went = window.sends_held(MAIN, held.clone());
    let out = goes(&mut window, &went);
    assert_eq!(sends(&out), 0);
    let asks = |effect: &Effect| matches!(effect, Effect::AskForSdk { .. });
    assert!(out.effects.iter().any(asks));
    assert_eq!(window.on_its_way(MAIN).len(), 1, "it shows as sent");

    // Declined, it is back, and nothing of it goes later.
    let declined = ClaudeSetupChange::DeclineSdk(key(HOME));
    let out = window.take(Input::ClaudeSetup(declined));
    let [Effect::HeldBack(HeldBack { messages, .. })] = &out.effects[..] else {
        panic!("it is told of");
    };
    assert_eq!(messages[..], [(went.message.clone(), id("a"))]);
    let back = window.refuses(&went.message, MAIN, true);
    assert_eq!(back, Some(held.clone()));
    let installed = json!({ "phase": "succeeded", "installedVersion": "0.3.321" });
    assert_eq!(sends(&sdk(&mut window, home, installed.clone())), 0);

    // It goes once it can.
    sdk(&mut window, home, json!({ "phase": "idle" }));
    let went = window.sends_held(MAIN, held);
    goes(&mut window, &went);
    assert_eq!(sends(&sdk(&mut window, home, installed)), 1);
    assert_eq!(window.on_its_way(MAIN).len(), 1);
}

#[test]
fn an_answer_from_a_server_that_is_not_on_screen_ends_what_waits_for_it_alone() {
    let (mut window, home) = window();
    let went = window.sends_held(MAIN, with_file("Look", "shot.png"));
    let away = window.follow(AWAY, "away");
    window.take(Input::ServerLeft);
    window.take(Input::ServerShown(key(AWAY)));
    window.take(new_thread("project"));
    let out = window.take(Input::Launched {
        server: home,
        thread: id("elsewhere"),
    });
    assert!(out.requests.is_empty() && out.effects.is_empty());
    window.server_has(home, &went);
    assert!(window.state.pictures().is_empty());
    // It opens nothing here, also as this server lists one of that name.
    let listing = super::beside::listing(&[("elsewhere", "/a")]);
    window.shell(away, listing);
    assert_eq!(window.state.selected(), None);
}

#[test]
fn a_picture_is_one_of_the_state_only_while_that_has_its_file() {
    let (mut window, _) = window();
    let ids = |window: &Window| {
        let pictures = window.state.pictures().into_iter();
        pictures.collect::<Vec<PictureId>>()
    };
    let went = window.sends_held(MAIN, with_file("Look", "shot.png"));
    assert_eq!(ids(&window).len(), 1);
    window.refuses(&went.message, MAIN, false);
    assert_eq!(ids(&window), []);
}
