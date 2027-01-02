//! What of a conversation lasts how long: until it is of another thread, until its stream
//! starts over, or until the user goes on.

use tern_conversation::context::ContextUsage;
use tern_conversation::facts::{Facts, Silence, UnderWay, WaitingApproval};
use tern_core::command::Attempt;
use tern_core::panel::PanelTab;
use tern_protocol::command::Command;
use tern_protocol::ids::{RunId, RuntimeRequestId};
use tern_protocol::thread::PromptSuggestion;

use super::super::super::{
    DraftPlace, OpenTalk, Pane, PanelChange, ShownTalk, Starts, StreamId, SubagentChange,
    TabChange, TalkAsk, TalkChange, TalkFailure,
};
use super::beside::{id, listing, select, window};
use super::*;

const PANES: [Pane; 2] = [Pane::Main, Pane::Beside];
const REFUSED: &str = "the server said no";

fn failed() -> TalkFailure {
    TalkFailure::Of(Attempt::Change, REFUSED.into())
}

fn facts(working: bool, completed: Option<&str>) -> Facts {
    Facts {
        working,
        completed: completed.map(|run| RunId(run.into())),
        ..came()
    }
}

/// As [`window`], with the thread `child` beside the thread `a`.
pub(super) fn window_of_two() -> (Window, ServerId) {
    let (mut window, server) = window();
    window.tab(TabChange::Open(PanelTab::Subagent(id("child"))));
    assert_eq!(window.state.talk(Pane::Beside).thread, Some(id("child")));
    (window, server)
}

/// A thread whose first snapshot came, with nothing in it.
pub(super) fn came() -> Facts {
    Facts {
        loaded: true,
        ..Facts::none()
    }
}

impl Window {
    pub(super) fn stream(&self, pane: Pane) -> StreamId {
        self.state.talk(pane).stream
    }

    pub(super) fn talk_shown(&self, pane: Pane) -> ShownTalk {
        let [main, beside] = self.state.shown().talks;
        match pane {
            Pane::Main => main,
            Pane::Beside => beside,
        }
    }

    pub(super) fn tells(&mut self, stream: StreamId, facts: Facts) -> Out {
        self.take(Input::Talk(TalkChange::Told { stream, facts }))
    }

    /// The command that goes as the user stops the thread, if one does.
    fn stop_talk(&mut self, stream: StreamId) -> Option<Command> {
        let ask = TalkAsk::Stop;
        let out = self.take(Input::Talk(TalkChange::Asked { stream, ask }));
        assert!(out.requests.len() <= 1);
        out.requests.into_iter().next().map(|request| {
            let Request::Dispatch { command, .. } = request else {
                panic!("only a command goes");
            };
            *command
        })
    }

    pub(super) fn refuse_talk(&mut self, command: &Command) -> Out {
        self.take(command_answered(
            self.state.servers().active().unwrap().id(),
            command.id().clone(),
            None,
        ))
    }

    pub(super) fn fail(&mut self, pane: Pane, failure: TalkFailure) {
        self.take(Input::Talk(TalkChange::Failed { pane, failure }));
    }

    fn ask_talk(&mut self, pane: Pane, ask: TalkAsk) {
        let stream = self.stream(pane);
        self.take(Input::Talk(TalkChange::Asked { stream, ask }));
    }
}

#[test]
fn a_stop_goes_once_to_its_own_thread_and_ends_with_the_run_or_the_refusal() {
    let (mut window, _) = window_of_two();
    for (pane, other, thread) in [
        (Pane::Main, Pane::Beside, "a"),
        (Pane::Beside, Pane::Main, "child"),
    ] {
        let stream = window.stream(pane);
        window.tells(stream, facts(true, None));
        let stop = window.stop_talk(stream).unwrap();
        assert!(matches!(&stop, Command::ThreadStop { thread_id, .. } if *thread_id == id(thread)));
        assert_eq!(window.stop_talk(stream), None, "one is on its way");
        assert!(
            window.talk_shown(pane).composer.stopping
                && !window.talk_shown(other).composer.stopping
        );
        // Still at it.
        window.tells(stream, facts(true, None));
        assert!(window.talk_shown(pane).composer.stopping);
        // The run ends, and the next begins before anything is drawn.
        window.tells(stream, facts(false, None));
        window.tells(stream, facts(true, None));
        assert!(!window.talk_shown(pane).composer.stopping);

        let stop = window.stop_talk(stream).unwrap();
        // Another command for the same thread.
        window.refuse_talk(&tern_core::command::delete_thread(id(thread)));
        assert!(window.talk_shown(pane).composer.stopping);
        window.refuse_talk(&stop);
        assert!(!window.talk_shown(pane).composer.stopping);
    }
}

#[test]
fn a_stream_starts_over_only_as_the_connection_or_the_thread_does() {
    let (mut window, server) = window_of_two();
    let streams = |window: &Window| PANES.map(|pane| window.stream(pane));
    let first = streams(&window);
    for link in [
        Link::Connected,
        Link::Disconnected("gone".into()),
        Link::Unencrypted,
    ] {
        window.link(server, link);
        assert_eq!(streams(&window), first);
    }
    // Another server's connection is none of theirs.
    let away = window.follow(AWAY, "away");
    window.link(away, Link::Connecting);
    assert_eq!(streams(&window), first);

    window.stop_talk(first[0]);
    window.fail(Pane::Main, failed());
    window.link(server, Link::Connecting);
    let second = streams(&window);
    assert!(
        PANES
            .iter()
            .all(|pane| !first.contains(&window.stream(*pane)))
    );
    let main = window.talk_shown(Pane::Main);
    assert!(!main.composer.stopping);
    assert_eq!(main.failure, Some(failed()), "it is the thread's");

    // What was drawn or read before does nothing.
    assert_eq!(window.stop_talk(first[0]), None);
    window.tells(first[0], facts(false, Some("run")));
    assert_eq!(streams(&window), second);

    // The one on screen alone is another.
    window.take(select("b"));
    let OpenTalk {
        thread,
        stream,
        place,
    } = window.state.talk(Pane::Main);
    assert_eq!(thread, Some(id("b")));
    assert_eq!(place, Some(DraftPlace::Thread(id("b"))));
    assert_ne!(stream, second[0]);
    assert_eq!(window.talk_shown(Pane::Main).failure, None);
}

#[test]
fn what_failed_stays_until_the_user_goes_on() {
    let (mut window, server) = window_of_two();
    let command = || Box::new(tern_core::command::delete_thread(id("a")));
    let goes_on: [fn(Box<Command>) -> TalkAsk; 2] = [TalkAsk::Send, |_| TalkAsk::Attach];
    for pane in PANES {
        for ask in goes_on {
            window.fail(Pane::Main, failed());
            window.fail(Pane::Beside, failed());
            window.ask_talk(pane, ask(command()));
            let shows = PANES.map(|pane| window.talk_shown(pane).failure.is_some());
            assert_eq!(shows, PANES.map(|other| other != pane));
        }
    }
    // The new thread is the same one as it is begun again, also by way of none.
    window.shell(server, project(2, "other", "/other"));
    window.take(new_thread("project"));
    let folder = TalkFailure::NoFolder("/old".into());
    window.fail(Pane::Main, folder.clone());
    window.ask_talk(Pane::Main, TalkAsk::Attach);
    window.take(Input::Select(None));
    window.take(new_thread("project"));
    assert_eq!(window.talk_shown(Pane::Main).failure, Some(folder.clone()));
    window.take(new_thread("other"));
    assert_eq!(window.talk_shown(Pane::Main).failure, None);

    // It is over once the project has another folder.
    window.shell(server, project(3, "moves", "/old"));
    window.fail(Pane::Main, folder);
    window.shell(server, project(4, "moves", "/new"));
    assert_eq!(window.talk_shown(Pane::Main).failure, None);
}

#[test]
fn a_prompt_is_suggested_after_the_run_it_was_guessed_for_until_it_is_put_away() {
    let (mut window, _) = window_of_two();
    let suggest = |window: &mut Window, thread: &str, run: &str, text: &str| {
        window.take(Input::Talk(TalkChange::Suggested {
            thread: id(thread),
            suggestion: Some(PromptSuggestion {
                run_id: RunId(run.into()),
                text: text.into(),
            }),
        }));
    };
    let offered = |window: &Window| {
        PANES.map(|pane| {
            window
                .talk_shown(pane)
                .composer
                .suggestion
                .map(|suggestion| suggestion.text)
        })
    };
    let stream = window.stream(Pane::Main);
    suggest(&mut window, "a", "run", "Add tests");
    assert_eq!(
        offered(&window),
        [None, None],
        "the run is not known to be over"
    );
    window.tells(stream, facts(false, Some("run")));
    assert_eq!(offered(&window), [Some("Add tests".into()), None]);
    window.tells(stream, facts(true, None));
    assert_eq!(offered(&window), [None, None]);
    window.tells(stream, facts(false, Some("next")));
    assert_eq!(offered(&window), [None, None], "it was for the run before");
    suggest(&mut window, "a", "next", " ");
    assert_eq!(offered(&window), [None, None]);
    suggest(&mut window, "a", "next", "Go on");
    window.ask_talk(Pane::Main, TalkAsk::Dismiss(RunId("next".into())));
    assert_eq!(offered(&window), [None, None]);

    // Of the thread beside it none is offered, nor of one that is not on screen.
    let beside = window.stream(Pane::Beside);
    window.tells(beside, facts(false, Some("run")));
    suggest(&mut window, "child", "run", "Not here");
    suggest(&mut window, "b", "next", "Nor here");
    assert_eq!(offered(&window), [None, None]);
}

#[test]
fn the_notice_of_a_limit_wakes_the_window_as_it_reads_differently() {
    let (mut window, server) = window_of_two();
    let minute = Duration::from_secs(60);
    let limited = |window: &mut Window, reset: Duration| {
        let mut rows = super::beside::listing(&[("a", "/a"), ("child", "/child")]);
        let row = &mut rows["snapshot"]["threads"][1];
        row["status"] = json!("failed");
        row["latestRunId"] = json!("run");
        row["lastErrorClass"] = json!("usage_limit");
        row["usageLimitResetAt"] = json!((window.time() + reset).to_string());
        window.shell(server, rows);
    };
    limited(&mut window, minute);
    assert!(window.state.limits_lag());
    window.update_ended();
    assert!(!window.state.limits_lag());
    let due = window.now + minute;
    assert_eq!(window.state.on_screen.talks().limit_changes(), Some(due));

    // Nothing else puts it off or ends it.
    window.now += minute * 2;
    window.take(select("a"));
    assert_eq!(window.state.on_screen.talks().limit_changes(), Some(due));
    let notice = |window: &Window| window.state.shown().talks[1].limit;
    let before = notice(&window);
    let time = window.time();
    window.take(Input::Woke(time));
    assert_eq!(window.state.on_screen.talks().limit_changes(), None);
    assert!(before.is_some() && notice(&window).is_some());
    assert_ne!(notice(&window), before, "the conversation is drawn again");
    assert!(!window.state.limits_lag());

    // Another reset is another time to wake at, and none once the thread is gone.
    limited(&mut window, minute);
    window.update_ended();
    assert!(window.state.on_screen.talks().limit_changes().is_some());
    let tab = PanelTab::Subagent(id("child"));
    let slot = window.state.panel().slot();
    window.take(Input::Panel(PanelChange::In(slot, TabChange::Close(tab))));
    assert_eq!(window.state.on_screen.talks().limit_changes(), None);
}

#[test]
fn an_empty_conversation_says_what_its_first_message_starts_as_that_is_now() {
    let (mut window, server) = window_of_two();
    assert_eq!(window.talk_shown(Pane::Main).starts, None);
    let titled = |sequence: u64, title: &str| {
        json!({ "kind": "project.updated", "sequence": sequence, "project": {
            "id": "project", "title": title, "workspaceRoot": "/code",
            "createdAt": "2026-12-01T12:00:00Z", "updatedAt": "2026-12-01T12:00:00Z"
        } })
    };
    window.config(server, config());
    window.take(new_thread("project"));
    let starts = |window: &Window| window.talk_shown(Pane::Main).starts;
    assert_eq!(starts(&window), Some(Starts::WithoutProject));
    for (sequence, title) in [(2, "Parser"), (3, "Compiler")] {
        window.shell(server, titled(sequence, title));
        assert_eq!(
            starts(&window),
            Some(Starts::InProject {
                title: title.into(),
                or_none: true,
            })
        );
    }

    // A new subagent is named after its thread.
    window.take(Input::Select(Some(id("a"))));
    window.take(Input::Subagents(SubagentChange::OpenNew));
    for title in ["Parser", "Compiler"] {
        let mut rows = listing(&[("a", "/a")]);
        rows["snapshot"]["threads"][0]["title"] = json!(title);
        window.shell(server, rows);
        let Some(Starts::Subagent(Some(parent))) = window.talk_shown(Pane::Beside).starts else {
            panic!("a subagent of a thread starts");
        };
        assert_eq!((parent.id, parent.title.as_str()), (id("a"), title));
    }
}

#[test]
fn a_silent_agent_goes_by_the_name_the_user_gave_it() {
    let (mut window, server) = window_of_two();
    let named = |name: Option<&str>| {
        json!({ "providers": [{
            "instanceId": "omp", "driver": "acpRegistry", "displayName": name, "enabled": true,
            "installed": true, "status": "ready", "models": [],
        }] })
    };
    for pane in PANES {
        window.config(server, named(Some("Oh My Pi")));
        let silence = Silence {
            agent: "omp".into(),
            since: "2026-12-01T09:00:00.000Z".into(),
        };
        let silent = Facts {
            silence: Some(silence.clone()),
            ..facts(true, None)
        };
        window.tells(window.stream(pane), silent);
        let shown = window.talk_shown(pane).silence.unwrap();
        assert_eq!(
            (shown.agent.as_str(), &shown.since),
            ("Oh My Pi", &silence.since)
        );
        // The user gives it another name, and then none.
        window.config(server, named(Some("Pi")));
        assert_eq!(window.talk_shown(pane).silence.unwrap().agent, "Pi");
        window.config(server, named(None));
        assert_eq!(window.talk_shown(pane).silence, Some(silence));

        window.tells(window.stream(pane), facts(true, None));
        assert_eq!(window.talk_shown(pane).silence, None);
    }
}

#[test]
fn a_conversation_has_the_seconds_counted_while_its_thread_or_a_message_to_it_works() {
    let second = Duration::from_secs(1);
    let counts = |window: &Window| window.state.wakes().earliest() <= window.now + second;
    for pane in PANES {
        let (mut window, _) = window_of_two();
        let stream = window.stream(pane);
        assert!(!counts(&window), "{pane:?}");
        window.tells(stream, facts(true, None));
        assert!(counts(&window), "{pane:?}");
        window.tells(stream, facts(false, None));
        assert!(!counts(&window), "{pane:?}");
        window.sends(pane, "Go on");
        assert!(counts(&window), "{pane:?}");
        // Nobody sees the conversation any more.
        window.take(Input::ServerLeft);
        assert!(!counts(&window), "{pane:?}");
    }
}

#[test]
fn a_conversation_is_another_one_each_second_while_its_thread_works_alone() {
    for (at, pane) in PANES.into_iter().enumerate() {
        let (mut window, _) = window_of_two();
        let second = |window: &mut Window| {
            window.now += Duration::from_secs(1);
            let time = window.time();
            window.take(Input::Woke(time));
            window.state.shown().talks.map(|talk| talk.seconds)
        };
        assert_eq!(second(&mut window), [None, None]);
        window.tells(window.stream(pane), facts(true, None));
        let (before, after) = (second(&mut window), second(&mut window));
        assert!(before[at].is_some() && before[at] != after[at], "{pane:?}");
        assert_eq!(after[1 - at], None, "{pane:?}");
    }
}

#[test]
fn the_thread_panel_is_given_how_full_the_context_of_the_thread_on_screen_is() {
    let (mut window, _) = window_of_two();
    let usage = ContextUsage {
        used: 40,
        window: 100,
        parts: Vec::new(),
        auto_compact_at: None,
        cache_expires_at: None,
        compacted: true,
    };
    for pane in PANES {
        let told = Facts {
            context: Some(usage.clone()),
            ..came()
        };
        window.tells(window.stream(pane), told);
        let given = window.state.shown().context;
        assert_eq!(given, (pane == Pane::Main).then(|| usage.clone()));
        window.tells(window.stream(pane), came());
        assert_eq!(window.state.context_usage(), None);
    }
}

#[test]
fn a_thread_is_of_the_conversation_that_has_it_open() {
    let (mut window, _) = window_of_two();
    assert_eq!(window.state.pane_of(&id("a")), Some(Pane::Main));
    assert_eq!(window.state.pane_of(&id("child")), Some(Pane::Beside));
    assert_eq!(window.state.pane_of(&id("b")), None);
    window.take(select("b"));
    assert_eq!(window.state.pane_of(&id("a")), None);
    assert_eq!(window.state.pane_of(&id("b")), Some(Pane::Main));
}

#[test]
fn a_composer_goes_by_the_run_the_queue_and_the_approvals_of_its_own_conversation() {
    for (pane, other) in [(Pane::Main, Pane::Beside), (Pane::Beside, Pane::Main)] {
        let (mut window, _) = window_of_two();
        let stream = window.stream(pane);
        let shown = |window: &Window| window.talk_shown(pane).composer;
        let others = |window: &Window| window.talk_shown(other).composer;
        let nothing = others(&window);
        let run = Some(UnderWay { can_steer: false });
        let approval = |can_respond| WaitingApproval {
            request: RuntimeRequestId("approval".into()),
            can_respond,
        };
        let told = |working, can_respond| Facts {
            working,
            under_way: run.filter(|_| working),
            queue_held: true,
            approvals: vec![approval(can_respond)],
            ..came()
        };
        // A run goes, so nothing has to go on with the queue.
        window.tells(stream, told(true, false));
        let goes = shown(&window);
        assert!(goes.working && !goes.resumes && !goes.declines);
        assert_eq!(goes.under_way, run);

        window.tells(stream, told(false, true));
        let rests = shown(&window);
        assert!(!rests.working && rests.resumes && rests.declines);
        assert_eq!(rests.under_way, None);
        assert_eq!(others(&window), nothing, "{pane:?}");

        // Nor while a message is about to start one.
        window.sends(pane, "Go on");
        assert!(!shown(&window).resumes);
    }
}
