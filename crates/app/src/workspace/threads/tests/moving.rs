//! A thread moves to another project by a new one there that carries its work on.

use tern_protocol::ids::MessageId;

use super::*;
use crate::workspace::test_support::thread;

const FIRST: &str = "the move's first message";

#[test]
fn a_moved_thread_is_settled_only_once_the_new_one_started() {
    run("moving::settled_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn settled_in_scratch(cx: &mut TestAppContext) {
    let id = |id: &str| ThreadId(id.into());
    let (workspace, cx) = open_window(cx);
    let (backend, mut sent) = Backend::record_dispatches();
    workspace.update(cx, |this, _| this.answer_by(backend));
    for starts in [false, true] {
        let settled = workspace.update(cx, |this, cx| {
            this.select(Some(id("a")), cx);
            let (from, first) = (id("b"), MessageId(FIRST.into()));
            this.take(Input::Moving { from, first }, cx);
            sent();
            if !starts {
                let refused =
                    Event::SendFailed(MessageId(FIRST.into()), id("c"), "no".to_owned().into());
                receive(this, refused, cx);
            }
            // One that starts in any case is another thread's, as a resend is.
            receive(this, Event::Launched(id("c")), cx);
            assert_eq!(this.state.selected(), Some(&id("a")));
            let settles = sent().into_iter().filter_map(|command| match command {
                Command::ThreadSettle { thread_id, .. } => Some(thread_id),
                _ => None,
            });
            settles.collect::<Vec<_>>()
        });
        let expected = if starts { vec![id("b")] } else { vec![] };
        assert_eq!(settled, expected);
    }
    workspace.update(cx, |this, cx| {
        let item = ShellStreamItem::ThreadUpdated {
            sequence: 1,
            location: ThreadLocation::Active,
            thread: Box::new(thread("c")),
        };
        receive(this, Event::Shell(item), cx);
        assert_eq!(this.state.selected(), Some(&id("c")));
    });
}
