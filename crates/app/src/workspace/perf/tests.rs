use gpui_kit::TestAppContext;
use tern_protocol::ids::ThreadId;

use crate::workspace::test_support::{self, open_window};

#[test]
fn a_benchmark_opens_a_thread_and_goes_back_without_a_click() {
    test_support::run_in_scratch(&format!("{}::asked_in_scratch", module_path!()));
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn asked_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    cx.update(|_, cx| {
        workspace.update(cx, |this, cx| {
            let thread = Some(ThreadId("b".into()));
            this.follow_request("open b", cx);
            assert_eq!(this.selected, thread);
            // One tern does not know, such as a later benchmark's.
            this.follow_request("close b", cx);
            assert_eq!(this.selected, thread);
            this.follow_request("close", cx);
            assert_eq!(this.selected, None);
        });
    });
}
