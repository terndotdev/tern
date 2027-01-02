//! A pane with values alone: no window has given them, and nothing answers what it asks.

use std::sync::{Arc, Mutex};

use gpui_kit::{App, AppContext as _, TestAppContext, px, size};
use tern_conversation::facts::Silence;
use tern_conversation::questions::ShownQuestion;
use tern_conversation_view::testing::question;
use tern_providers_view::content::Content;
use tern_ui::Sends;

use super::testing::{no_links, no_tasks};
use super::{PaneAsk, PaneView, ThreadId};
use crate::state::{AnswerAsk, OpenTalk, ShownTalk, StreamId, TalkAsk};

#[gpui_kit::test]
fn a_pane_draws_its_value_and_asks_by_the_names_of_what_it_drew(cx: &mut TestAppContext) {
    cx.update(gpui_kit::component::init);
    let asked = Arc::new(Mutex::new(Vec::new()));
    let hears = asked.clone();
    let asks = Sends::heard_by(move |ask, _| {
        if let PaneAsk::Talk(stream, TalkAsk::Answer(AnswerAsk::Pick { question, value })) = ask {
            hears.lock().unwrap().push((stream, question, value));
        }
    });
    let (pane, cx) = cx.add_window_view(|window, cx| {
        let providers = cx.new(|_| Content::default());
        PaneView::new(asks, &providers, &no_tasks(cx), no_links(), window, cx)
    });
    cx.simulate_resize(size(px(800.), px(700.)));
    let talk = OpenTalk {
        thread: Some(ThreadId("thread".into())),
        stream: StreamId::fresh(),
        place: None,
    };
    let stream = talk.stream;
    pane.update(cx, |pane, cx| pane.open(talk, cx));

    let active = question(false);
    let silence = Silence {
        agent: "Pi".into(),
        since: "2026-12-27T00:00:00Z".into(),
    };
    let value = ShownTalk {
        silence: Some(silence.clone()),
        question: Some(ShownQuestion {
            active: active.clone(),
            folded: false,
            draft: None,
            responding: false,
        }),
        ..ShownTalk::nothing()
    };
    pane.update(cx, |pane, cx| pane.show_talk(value, Vec::new(), cx));
    cx.run_until_parked();
    let silent = |pane: &PaneView, cx: &App| pane.conversation.read(cx).row_context().silence;
    assert_eq!(pane.read_with(cx, silent), Some(silence));
    let option = cx.debug_bounds("question-option-1").unwrap();
    cx.simulate_click(option.center(), Default::default());
    cx.run_until_parked();
    let picked = (stream, active.key(), "UI flexibility".to_owned());
    assert_eq!(*asked.lock().unwrap(), [picked]);

    // Nothing of it stays once the value has none.
    pane.update(cx, |pane, cx| {
        pane.show_talk(ShownTalk::nothing(), Vec::new(), cx);
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("question-option-1").is_none());
    assert_eq!(pane.read_with(cx, silent), None);
}
