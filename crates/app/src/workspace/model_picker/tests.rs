use super::{
    Backend, Command, Event, ModelPickerHost, ModelSelection, ServerKey, ThreadId, Workspace,
    WorkspaceModelPickerHost, test_support,
};
use gpui_kit::component::WindowExt as _;
use gpui_kit::{Context, TestAppContext};
use serde_json::json;
use tern_protocol::thread::{ThreadProjection, ThreadStreamItem};

fn projection(instance: &str) -> ThreadProjection {
    serde_json::from_value(json!({
        "thread": {"id":"a","activeProviderThreadId":"primary"},
        "providerThreads":[{"id":"primary","appThreadId":"a","providerInstanceId":instance,"firstRunOrdinal":1}],
        "runs":[{"id":"first","ordinal":1,"userMessageId":"m","status":"completed","providerThreadId":"primary"}],
        "messages":[],"runtimeRequests":[],"attempts":[],"turnItems":[],"visibleTurnItems":[]
    })).unwrap()
}

fn load(this: &Workspace, p: ThreadProjection, cx: &mut Context<Workspace>) {
    this.thread_view.update(cx, |view, cx| {
        let id = ThreadId("a".into());
        view.apply(
            &id,
            ThreadStreamItem::Snapshot {
                snapshot_sequence: 1,
                projection: Box::new(p),
                history_cursor: None,
                has_more_history: false,
            },
            cx,
        );
        view.apply(&id, ThreadStreamItem::Synchronized, cx);
    });
}

fn selected(this: &mut Workspace, instance: &str) {
    this.servers.active_mut().unwrap().shell.threads[0].model_selection =
        ModelSelection(json!({"instanceId":instance,"model":"flash"}));
}

fn setup(this: &mut Workspace, cx: &mut Context<Workspace>) {
    let providers = [
        ("home", "Personal", "antigravity"),
        ("work", "Work", "antigravity"),
        ("other", "Codex", "codex"),
    ]
    .map(|(id, name, driver)| {
        json!({
            "instanceId":id,"displayName":name,"driver":driver,"enabled":true,"installed":true,
            "status":"ready","models":[{"slug":"flash","name":"Gemini Flash"}]
        })
    });
    selected(this, "home");
    this.receive(&ServerKey(test_support::SERVER.into()),Event::Config(serde_json::from_value(json!({
        "providers":providers, "settings":{"favorites":[{"provider":"home","model":"flash"},{"provider":"work","model":"flash"}]}
    })).unwrap()),cx);
    this.select(Some(ThreadId("a".into())), cx);
}

#[test]
fn account_switch() {
    test_support::run_in_scratch(concat!(module_path!(), "::account_switch_in_scratch"));
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn account_switch_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = test_support::open_window(cx);
    cx.update(|_, cx| {
        tern_providers_view::model_picker::init(cx);
        crate::keymap::apply(cx);
    });
    let (backend, mut sent) = Backend::record_dispatches();
    let (home, work, other) = cx.update(|_, cx| {
        workspace.update(cx, |this, cx| {
            this.servers.active_mut().unwrap().backend = backend;
            setup(this, cx);
            let models = &this.models;
            (models[0].clone(), models[1].clone(), models[2].clone())
        })
    });
    let host = WorkspaceModelPickerHost {
        workspace: workspace.downgrade(),
        pane: super::Pane::Main,
    };
    cx.update(|_, cx| host.pick_model(&work, cx));
    assert!(sent().is_empty());
    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| {
            let mut wrong = projection("home");
            wrong.thread.id = ThreadId("b".into());
            load(this, wrong, cx);
            this.pick_model_choice(&work, cx);
            assert!(sent().is_empty());
            load(this, projection("home"), cx);
            this.set_model_picker_open(true, window, cx);
        })
    });
    cx.run_until_parked();
    cx.simulate_keystrokes(if cfg!(target_os = "linux") {
        "ctrl-2"
    } else {
        "cmd-2"
    });
    cx.run_until_parked();
    assert!(cx.update(|window, cx| window.has_active_dialog(cx)));
    cx.update(|_, cx| assert!(!workspace.read(cx).model_picker.read(cx).is_open()));
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(sent().is_empty());
    assert!(!cx.update(|window, cx| window.has_active_dialog(cx)));
    cx.update(|_, cx| host.pick_model(&work, cx));
    cx.run_until_parked();
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert!(
        matches!(&sent()[..], [Command::ThreadModelSet{model_selection,..}] if model_selection.0["instanceId"]=="work")
    );
    // Reselecting the original account before a send keeps its conversation.
    cx.update(|_, cx| {
        workspace.update(cx, |this, cx| {
            selected(this, "work");
            this.pick_model_choice(&home, cx);
            this.pick_model_choice(&other, cx);
        })
    });
    assert_eq!(sent().len(), 2);
    cx.update(|_, cx| {
        workspace.update(cx, |this, cx| {
            let mut same = work.clone();
            same.slug = "another".into();
            this.pick_model_choice(&same, cx);
            load(this, projection("other"), cx);
            this.pick_model_choice(&home, cx);
        })
    });
    assert_eq!(sent().len(), 2);
    cx.update(|_, cx| {
        workspace.update(cx, |this, cx| {
            load(this, projection("work"), cx);
            this.pick_model_choice(&home, cx);
        })
    });
    cx.run_until_parked();
    assert!(cx.update(|window, cx| window.has_active_dialog(cx)));
    cx.update(|_, cx| workspace.update(cx, |this, cx| this.select(Some(ThreadId("b".into())), cx)));
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert!(sent().is_empty());
}

#[test]
fn stale_confirmation() {
    test_support::run_in_scratch(concat!(module_path!(), "::stale_confirmation_in_scratch"));
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn stale_confirmation_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = test_support::open_window(cx);
    let key = ServerKey(test_support::SERVER.into());
    let other = ServerKey("wss://other.invalid".into());
    let (backend, mut sent) = Backend::record_dispatches();
    let (replacement, mut replaced) = Backend::record_dispatches();
    cx.update(|_, cx| {
        workspace.update(cx, |this, cx| {
            let server = test_support::fake_server(replacement.clone(), Default::default(), cx);
            this.servers.insert(other.clone(), server);
        })
    });
    for change in [
        "server",
        "connection",
        "backend",
        "target",
        "conversation",
        "selection",
        "settings",
    ] {
        cx.update(|_, cx| {
            workspace.update(cx, |this, cx| {
                this.servers.activate(&key);
                let server = this.servers.active_mut().unwrap();
                server.backend = backend.clone();
                server.status = tern_backend::ConnectionStatus::Connected;
                setup(this, cx);
                load(this, projection("home"), cx);
                this.picker_jump(2, cx);
            })
        });
        cx.run_until_parked();
        assert!(
            cx.update(|window, cx| window.has_active_dialog(cx)),
            "{change}"
        );
        cx.update(|_, cx| {
            workspace.update(cx, |this, cx| {
                let server = this.servers.active_mut().unwrap();
                match change {
                    "server" => {
                        this.servers.activate(&other);
                    }
                    "connection" => server.status = tern_backend::ConnectionStatus::Connecting,
                    "backend" => server.backend = replacement.clone(),
                    "target" => this.models[1].provider = "Replacement".into(),
                    "conversation" => load(this, projection("other"), cx),
                    "selection" => selected(this, "other"),
                    "settings" => server
                        .settings_revision
                        .set(server.settings_revision.get() + 1),
                    _ => unreachable!(),
                }
            })
        });
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert!(
            !cx.update(|window, cx| window.has_active_dialog(cx)),
            "{change}"
        );
        assert!(sent().is_empty() && replaced().is_empty(), "{change}");
    }
}

#[test]
fn codex_shadow_switch() {
    test_support::run_in_scratch(concat!(module_path!(), "::codex_shadow_switch_in_scratch"));
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn codex_shadow_switch_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = test_support::open_window(cx);
    let (backend, mut sent) = Backend::record_dispatches();
    let shadow = "codex_shadow_00000000-0000-4000-8000-000000000001";
    let (direct,home)=cx.update(|_,cx|{
        tern_providers_view::model_picker::init(cx);
        crate::keymap::apply(cx);
        workspace.update(cx,|this,cx|{
            this.servers.active_mut().unwrap().backend=backend;
            selected(this,"codex");
            let providers=["codex",shadow,"managed"].map(|id|json!({
                "instanceId":id,"displayName":id,"driver":"codex","enabled":true,"installed":true,
                "status":"ready","models":[{"slug":"flash","name":"Model"}]
            }));
            this.receive(&ServerKey(test_support::SERVER.into()),Event::Config(serde_json::from_value(json!({
                "providers":providers,"settings":{"providerInstances":{(shadow):{"driver":"codex","enabled":true,"config":{"setupMode":"shadow"}}}}
            })).unwrap()),cx);
            this.select(Some(ThreadId("a".into())),cx);
            load(this,projection("codex"),cx);
            let choice=|id:&str|this.models.iter().find(|m|m.instance_id==id).unwrap().clone();
            let managed=choice("managed");
            let pair=(choice("codex"),choice(shadow));
            this.pick_model_choice(&managed,cx);
            pair
        })
    });
    assert_eq!(sent().len(), 1);
    for action in ["cancel", "stale", "confirm"] {
        cx.update(|_, cx| workspace.update(cx, |this, cx| this.pick_model_choice(&home, cx)));
        cx.run_until_parked();
        assert!(cx.update(|window, cx| window.has_active_dialog(cx)));
        assert!(sent().is_empty());
        if action == "stale" {
            cx.update(|_, cx| {
                workspace.update(cx, |this, _| {
                    let revision = &this.servers.active().unwrap().settings_revision;
                    revision.set(revision.get() + 1);
                })
            });
        }
        cx.simulate_keystrokes(if action == "cancel" {
            "escape"
        } else {
            "enter"
        });
        cx.run_until_parked();
        assert_eq!(sent().len(), usize::from(action == "confirm"));
    }
    cx.update(|_, cx| {
        workspace.update(cx, |this, cx| {
            selected(this, shadow);
            this.pick_model_choice(&direct, cx);
        })
    });
    assert_eq!(sent().len(), 1);
    cx.update(|_, cx| {
        workspace.update(cx, |this, cx| {
            load(this, projection(shadow), cx);
            this.pick_model_choice(&direct, cx);
        })
    });
    cx.run_until_parked();
    assert!(cx.update(|window, cx| window.has_active_dialog(cx)));
    assert!(sent().is_empty());
}
