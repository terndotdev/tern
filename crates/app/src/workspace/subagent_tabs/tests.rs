use gpui_kit::{Context, TestAppContext};
use serde_json::json;
use tern_backend::Event;
use tern_core::panel::PanelTab;
use tern_protocol::ids::ThreadId;

use crate::workspace::test_support::{self, SERVER, open_window};
use crate::workspace::{ServerKey, Workspace};

fn run(test: &str) {
    test_support::run_in_scratch(&format!("{}::{test}", module_path!()));
}

fn id(id: &str) -> ThreadId {
    ThreadId(id.into())
}

fn subagent(child: &str) -> PanelTab {
    PanelTab::Subagent(id(child))
}

fn beside(this: &Workspace, cx: &Context<Workspace>) -> Option<ThreadId> {
    this.side_view.read(cx).open_thread().cloned()
}

#[test]
fn a_subagent_opens_beside_its_thread_and_goes_with_it() {
    run("subagent_tab_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn subagent_tab_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    cx.update(|_, cx| {
        workspace.update(cx, |this, cx| {
            this.select(Some(id("a")), cx);
            this.open_subagent_tab(id("one"), cx);
            this.open_subagent_tab(id("two"), cx);
            // The main view keeps the thread.
            assert_eq!(this.selected, Some(id("a")));
            assert_eq!(this.panel.tabs.tabs(), [subagent("one"), subagent("two")]);
            assert_eq!(beside(this, cx), Some(id("two")));

            // Selecting one again shows the tab it has.
            this.open_subagent_tab(id("one"), cx);
            assert_eq!(this.panel.tabs.tabs().len(), 2);
            assert!(this.panel.tabs.is_active(&subagent("one")));
            assert_eq!(beside(this, cx), Some(id("one")));

            // Another thread shows none of them.
            this.select(Some(id("b")), cx);
            assert!(this.panel.tabs.is_empty());
            assert_eq!(beside(this, cx), None);

            // They come back with their thread, as it left them.
            this.select(Some(id("a")), cx);
            assert_eq!(this.panel.tabs.tabs(), [subagent("one"), subagent("two")]);
            assert!(this.panel.tabs.is_active(&subagent("one")));
            assert_eq!(beside(this, cx), Some(id("one")));

            // Closing the one that shows moves the conversation to the next.
            this.let_go(&subagent("one"), cx);
            assert_eq!(beside(this, cx), Some(id("two")));
            this.let_go(&subagent("two"), cx);
            assert_eq!(beside(this, cx), None);
        });
    });
}

#[test]
fn a_subagent_tab_shows_the_logo_of_its_provider() {
    run("tab_logo_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn tab_logo_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    cx.update(|_, cx| {
        workspace.update(cx, |this, cx| {
            let server = ServerKey(SERVER.into());
            let config = json!({ "providers": [{
                "instanceId": "codex", "displayName": "Codex", "driver": "codex",
                "enabled": true, "installed": true, "status": "ready",
                "models": [{ "slug": "fake-model", "name": "fake-model" }]
            }] });
            this.receive(
                &server,
                Event::Config(serde_json::from_value(config).unwrap()),
                cx,
            );
            let child = |id: &str, instance: &str| {
                let mut child = test_support::thread(id);
                child.lineage = serde_json::from_value(
                    json!({ "parentThreadId": "a", "relationshipToParent": "subagent" }),
                )
                .unwrap();
                child.model_selection =
                    serde_json::from_value(json!({ "instanceId": instance, "model": "m" }))
                        .unwrap();
                child
            };
            let threads = &mut this.servers.get_mut(&server).unwrap().shell.threads;
            threads.push(child("one", "codex"));
            threads.push(child("two", "gone"));
            this.select(Some(id("a")), cx);
            // The provider that runs it, as its row in the Agents section shows.
            assert_eq!(
                this.tab_driver(&subagent("one"), cx).as_deref(),
                Some("codex")
            );
            // One whose provider is not known keeps the tab's own icon.
            assert_eq!(this.tab_driver(&subagent("two"), cx), None);
            assert_eq!(this.tab_driver(&PanelTab::SideChat(id("one")), cx), None);
        });
    });
}
