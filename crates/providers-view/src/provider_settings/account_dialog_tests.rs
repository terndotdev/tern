use super::{
    AccountPageAsk, AccountServer, Content, ProvidersState, ProvidersView, Service, add_account,
};
use crate::host::{AccountRequest, ServerAsk, SetupReply};
use crate::minutes_setting::{self, Item as Minutes, Shown};
use gpui_kit::component::{Root, WindowExt as _};
use gpui_kit::{App, AppContext as _, Empty, Entity, Global, TestAppContext, px, size};
use std::cell::{Cell, RefCell};
use tern_core::Unique;
use tern_providers::provider_settings::AccountPage;
use tern_ui::Sends;

/// The servers that were on screen as something was written, and where the one is that is.
struct Writes(RefCell<Vec<String>>, Entity<Content>);
impl Global for Writes {}

fn record(cx: &App) {
    let Writes(writes, content) = cx.global::<Writes>();
    let origin = &content.read(cx).providers().unwrap().origin;
    writes.borrow_mut().push(origin.clone());
}

/// What is done with what the user changes of an account.
struct Hears(fn(AccountServer, AccountRequest, SetupReply, &mut App));
impl Global for Hears {}

/// The page of the accounts of `service`, as it is open.
fn page_of(service: Service) -> Option<(Unique, AccountPage)> {
    Some((Unique::fresh(), AccountPage::BuiltIn(service)))
}

/// Has the page open that `view` asks for, as the settings page does.
fn opens_what_is_asked(view: &Entity<ProvidersView>, cx: &mut App) {
    cx.subscribe(view, |view, ask: &AccountPageAsk, cx| {
        let page = match ask {
            AccountPageAsk::Open(page) => Some((Unique::fresh(), page.clone())),
            AccountPageAsk::Close(_) => None,
        };
        view.update(cx, |view, cx| view.follow_page(page, cx));
    })
    .detach();
}

/// Counts an asked time.
fn minutes(item: Minutes, cx: &App) -> Shown {
    ASKED.set(ASKED.get() + 1);
    minutes_setting::example(item, cx)
}

fn publish(content: &Entity<Content>, mut state: ProvidersState, cx: &mut App) {
    state.asks = Sends::heard_by(|ask, cx| match ask {
        ServerAsk::Account(change, reply) => {
            let (server, request) = *change;
            (cx.global::<Hears>().0)(server, request, reply, cx);
        }
        ServerAsk::SaveInstance { .. } => record(cx),
        ServerAsk::Setup(..) | ServerAsk::Check { .. } | ServerAsk::InstallClaude(_) => {}
    });
    content.update(cx, |content, cx| content.show_providers(Some(state), cx));
}

fn show(content: &Entity<Content>, origin: &str, connected: bool, loaded: bool, cx: &mut App) {
    publish(
        content,
        ProvidersState {
            origin: origin.into(),
            connected,
            providers: loaded.then(Vec::new),
            saved: [("work".into(), serde_json::json!({"driver":"codex"}))]
                .into_iter()
                .collect(),
            ..Default::default()
        },
        cx,
    );
}

#[derive(Debug, Clone, Copy)]
enum Action {
    AddGoogle,
    RemoveGoogle,
    Add(Service),
    Remove,
}

thread_local! {
    /// How many rows asked for one of the agents' times.
    static ASKED: Cell<usize> = const { Cell::new(0) };
}

fn init(cx: &mut TestAppContext) -> Entity<Content> {
    cx.update(|cx| {
        let content = cx.new(|_| Content::default());
        gpui_kit::init(cx);
        cx.set_reduce_motion(true);
        cx.set_global(Writes(RefCell::default(), content.clone()));
        // It gets no answer, as when it could not go out.
        cx.set_global(Hears(|_, _, _, cx| record(cx)));
        content
    })
}

#[gpui_kit::test]
fn account_dialogs_only_write_to_the_server_that_opened_them(cx: &mut TestAppContext) {
    let content = init(cx);
    let (_, cx) = cx.add_window_view(|window, cx| Root::new(cx.new(|_| Empty), window, cx));
    cx.simulate_resize(size(px(960.), px(800.)));
    cx.run_until_parked();

    for (origin, connected, loaded) in [
        ("one", true, true),
        ("two", true, true),
        ("two", true, false),
        ("one", true, false),
        ("one", false, true),
    ] {
        for action in [
            Action::AddGoogle,
            Action::RemoveGoogle,
            Action::Add(Service::Google),
            Action::Remove,
            Action::Add(Service::Codex),
        ] {
            cx.update(|window, cx| {
                show(&content, "one", true, true, cx);
                let state = content.read(cx).providers().unwrap();
                let server = AccountServer::new(
                    state,
                    match action {
                        Action::Add(_) => None,
                        Action::Remove => Some("work"),
                        _ => Some("antigravity"),
                    },
                );
                match action {
                    Action::AddGoogle => {
                        ProvidersView::confirm_add_google(server, false, window, cx)
                    }
                    Action::RemoveGoogle => ProvidersView::confirm_remove_google(
                        server,
                        "antigravity".into(),
                        window,
                        cx,
                    ),
                    Action::Add(service) => add_account::open(server, service, window, cx),
                    Action::Remove => ProvidersView::confirm_remove_account(
                        server,
                        "work".into(),
                        "Work".into(),
                        window,
                        cx,
                    ),
                }
            });
            cx.run_until_parked();
            // A notification can change the active server while the window keeps its dialog.
            cx.update(|_, cx| show(&content, origin, connected, loaded, cx));
            cx.run_until_parked();
            assert!(cx.debug_bounds("dialog-0").is_some());
            cx.simulate_keystrokes("enter");
            cx.run_until_parked();
            cx.update(|window, cx| {
                let writes = cx.global::<Writes>().0.take();
                let expected = if origin == "one" && connected && loaded {
                    vec!["one"]
                } else {
                    vec![]
                };
                assert_eq!(
                    writes, expected,
                    "{action:?} on {origin}, connected={connected}, loaded={loaded}"
                );
                if window.has_active_dialog(cx) {
                    window.close_dialog(cx);
                }
            });
            cx.run_until_parked();
        }
    }
}

#[gpui_kit::test]
fn account_target_expires_on_reconnection_or_replacement(cx: &mut TestAppContext) {
    cx.update(|cx| {
        let content = cx.new(|_| Content::default());
        let target = |cx: &mut App| {
            show(&content, "one", true, true, cx);
            AccountServer::new(content.read(cx).providers().unwrap(), Some("work"))
        };
        let old = target(cx);
        show(&content, "one", false, true, cx);
        let connected = target(cx);
        assert!(old.current(cx).is_none());
        let mut state = connected.current(cx).unwrap().clone();
        state
            .saved
            .insert("other".into(), serde_json::json!({"driver":"codex"}));
        publish(&content, state.clone(), cx);
        assert!(connected.current(cx).is_some());
        state.saved.remove("work");
        publish(&content, state, cx);
        let restored = target(cx);
        assert!(connected.current(cx).is_none());
        let mut state = restored.current(cx).unwrap().clone();
        state.saved["work"]["displayName"] = serde_json::json!("Replacement");
        publish(&content, state, cx);
        assert!(restored.current(cx).is_none());
    });
}

#[gpui_kit::test]
fn picker_rechecks_the_server_and_method_for_both_buttons(cx: &mut TestAppContext) {
    use gpui_kit::base::test_support;
    let content = init(cx);
    let (_, cx) = cx.add_window_view(|window, cx| Root::new(cx.new(|_| Empty), window, cx));
    cx.simulate_resize(size(px(960.), px(800.)));
    let view = cx
        .update(|window, cx| cx.new(|cx| ProvidersView::new(content.clone(), minutes, window, cx)));
    let publish = |origin: &str, name: &str, cx: &mut App| {
        let auth = serde_json::from_value(serde_json::json!({
            "instanceId":"work","phase":"idle",
            "methods":[{"id":"chatgpt-profile:test","name":name,"canRemove":true}]
        }))
        .unwrap();
        publish(
            &content,
            ProvidersState {
                origin: origin.into(),
                connected: true,
                providers: Some(vec![]),
                setup: [(
                    "work".into(),
                    super::SetupState {
                        auth: Some(auth),
                        install: None,
                    },
                )]
                .into(),
                ..Default::default()
            },
            cx,
        );
    };
    for button in ["picker-remove", "picker-continue"] {
        for (origin, name, allowed) in [
            ("two", "Test", false),
            ("one", "Changed", false),
            ("one", "Test", true),
        ] {
            cx.update(|window, cx| {
                publish("one", "Test", cx);
                view.update(cx, |view, cx| view.open_picker("work".into(), window, cx));
            });
            cx.run_until_parked();
            cx.update(|window, cx| {
                publish(origin, name, cx);
                window.draw(cx).clear(cx);
            });
            let at = cx.update(|window, _| {
                test_support::find(window, &[], &button.into())
                    .unwrap()
                    .bounds()
                    .center()
            });
            cx.simulate_click(at, Default::default());
            cx.run_until_parked();
            cx.update(|window, cx| {
                let writes = cx.global::<Writes>().0.take();
                assert_eq!(
                    writes,
                    if allowed { vec!["one"] } else { vec![] },
                    "{button} {origin} {name}"
                );
                if window.has_active_dialog(cx) {
                    window.close_dialog(cx);
                }
            });
            cx.run_until_parked();
        }
    }
}

#[gpui_kit::test]
fn codex_setup_requires_a_successful_create_on_the_original_server(cx: &mut TestAppContext) {
    use crate::host::AccountRequest;
    use serde_json::json;
    use tokio::sync::oneshot;
    struct Pending(
        String,
        serde_json::Value,
        oneshot::Sender<Result<(), String>>,
    );
    impl Global for Pending {}
    let content = init(cx);
    let (_, cx) = cx.add_window_view(|window, cx| Root::new(cx.new(|_| Empty), window, cx));
    cx.simulate_resize(size(px(960.), px(800.)));
    for (origin, success, enter) in [
        ("two", true, false),
        ("one", false, false),
        ("one", false, true),
        ("one", true, false),
        ("one", true, true),
    ] {
        cx.update(|window, cx| {
            cx.global_mut::<Hears>().0 = |_, request, reply, cx| match request {
                AccountRequest::Add(id, value) => cx.set_global(Pending(id, value, reply)),
                AccountRequest::Setup(tern_backend::SetupCall::SignIn(_)) => record(cx),
                _ => panic!("unexpected setup step"),
            };
            show(&content, "one", true, true, cx);
            let server = AccountServer::new(content.read(cx).providers().unwrap(), None);
            add_account::open(server, Service::Codex, window, cx);
        });
        cx.run_until_parked();
        if enter {
            cx.simulate_keystrokes("enter");
        } else {
            let at = cx.update(|window, _| {
                gpui_kit::base::test_support::find(window, &[], &"add-account-continue".into())
                    .unwrap()
                    .bounds()
                    .center()
            });
            cx.simulate_click(at, Default::default());
        }
        cx.run_until_parked();
        let reply = cx.update(|_, cx| {
            let Pending(id, value, reply) = cx.remove_global::<Pending>();
            let provider = serde_json::from_value(json!({
                "instanceId":id,"driver":"codex","enabled":true,"installed":true,
                "status":"warning","models":[],"setup":{"canInstall":false,"canAuthenticate":true}
            }))
            .unwrap();
            let auth = serde_json::from_value(json!({"instanceId":id,"phase":"idle"})).unwrap();
            let mut state = ProvidersState {
                origin: origin.into(),
                connected: true,
                providers: Some(vec![provider]),
                ..Default::default()
            };
            state.saved.insert(id.clone(), value);
            state.setup.insert(
                id,
                super::SetupState {
                    auth: Some(auth),
                    install: None,
                },
            );
            publish(&content, state, cx);
            reply
        });
        cx.run_until_parked();
        cx.update(|_, cx| assert!(cx.global::<Writes>().0.borrow().is_empty()));
        reply
            .send(if success {
                Ok(())
            } else {
                Err("failed".into())
            })
            .unwrap();
        cx.run_until_parked();
        cx.update(|window, cx| {
            if !success {
                assert!(
                    gpui_kit::base::test_support::find(window, &[], &"add-account-later".into())
                        .is_some()
                );
            }
            assert_eq!(
                cx.global::<Writes>().0.take(),
                if success && origin == "one" {
                    vec!["one"]
                } else {
                    vec![]
                }
            );
            window.close_dialog(cx);
        });
        cx.run_until_parked();
    }
}

fn publish_overview(
    content: &Entity<Content>,
    visual: &mut gpui_kit::VisualTestContext,
    state: &ProvidersState,
) {
    visual.update(|_, cx| publish(content, state.clone(), cx));
    visual.run_until_parked();
}

fn overview_count(
    visual: &mut gpui_kit::VisualTestContext,
    service: Service,
    title: &str,
    expected: &str,
) {
    visual.update(|window, _| {
        let id = format!("accounts-{}", service.driver());
        let row = gpui_kit::base::test_support::find(window, &[], &id.into()).unwrap();
        assert_eq!(row.role(), Some(gpui_kit::Role::Button));
        let (label, description) = row.label().unwrap().split_once(". ").unwrap();
        assert_eq!(label, title);
        assert_eq!(
            description.split_once(". ").map_or("", |(_, count)| count),
            expected
        );
    });
}

#[gpui_kit::test]
fn codex_overview_counts_registrations_and_separate_homes_once(cx: &mut TestAppContext) {
    use serde_json::json;

    let content = init(cx);
    let (_, visual) =
        cx.add_window_view(|window, cx| ProvidersView::new(content.clone(), minutes, window, cx));
    visual.simulate_resize(size(px(760.), px(820.)));
    let mut state = ProvidersState {
        origin: "fake-server".into(),
        connected: true,
        providers: Some(tern_providers::testing::providers()),
        ..Default::default()
    };
    let auth = |accounts: &[serde_json::Value]| super::SetupState {
        auth: Some(
            serde_json::from_value(json!({
                "instanceId":"codex", "phase":"idle", "accounts":accounts,
            }))
            .unwrap(),
        ),
        install: None,
    };
    let accounts = [
        json!({"methodId":"fake-a","displayName":"First","active":true,"canSelect":false}),
        json!({"methodId":"fake-b","displayName":"Second","active":false,"canSelect":false}),
    ];
    let mut check = |state: &ProvidersState, expected: &str| {
        publish_overview(&content, visual, state);
        overview_count(visual, Service::Codex, "Codex accounts", expected);
    };

    check(&state, "1 account");
    let signed_in = state.providers.as_mut().unwrap()[0].auth.take();
    check(&state, "");
    state.saved.insert(
        "codex".into(),
        json!({"driver":"codex","config":{"setupMode":"managed"}}),
    );
    check(&state, "");
    state.providers.as_mut().unwrap()[0].auth = signed_in;
    state.setup.insert("codex".into(), auth(&accounts));
    check(&state, "2 accounts");
    state.saved.insert(
        "codex_shadow_00000000-0000-4000-8000-000000000001".into(),
        json!({"driver":"codex","config":{"setupMode":"shadow"}}),
    );
    check(&state, "3 accounts");
    state.refreshing.insert("codex".into());
    check(&state, "3 accounts");
    state.connected = false;
    check(&state, "");
    state.connected = true;
    check(&state, "3 accounts");
    state.setup.insert("codex".into(), auth(&accounts[..1]));
    check(&state, "2 accounts");
    state.setup.insert("codex".into(), auth(&[]));
    check(&state, "1 account");
    state
        .saved
        .remove("codex_shadow_00000000-0000-4000-8000-000000000001");
    check(&state, "");
}

#[gpui_kit::test]
fn google_overview_counts_the_first_and_signed_out_accounts(cx: &mut TestAppContext) {
    use serde_json::json;

    let content = init(cx);
    let (_, visual) =
        cx.add_window_view(|window, cx| ProvidersView::new(content.clone(), minutes, window, cx));
    visual.simulate_resize(size(px(760.), px(820.)));
    let mut state = ProvidersState {
        origin: "fake-server".into(),
        connected: true,
        ..Default::default()
    };
    publish_overview(&content, visual, &state);
    visual.update(|window, _| {
        use gpui_kit::base::test_support::find;
        assert!(find(window, &[], &"accounts-codex".into()).is_none());
        assert!(find(window, &[], &"accounts-antigravity".into()).is_none());
    });
    let mut check = |state: &ProvidersState, expected: &str| {
        publish_overview(&content, visual, state);
        overview_count(visual, Service::Google, "Antigravity accounts", expected);
    };
    state.providers = Some(tern_providers::testing::providers());
    check(&state, "");
    let config = tern_providers::testing::google_account_config();
    state.providers = Some(config.providers);
    check(&state, "1 account");
    state.saved = config.settings.provider_instances;
    check(&state, "3 accounts");
    state.saved.retain(|id, _| id == "antigravity");
    check(&state, "1 account");

    let first = state
        .providers
        .as_mut()
        .unwrap()
        .iter_mut()
        .find(|p| p.instance_id == "antigravity")
        .unwrap();
    first.auth = None;
    check(&state, "1 account");
    state.saved.clear();
    check(&state, "");
    state.saved.insert(
        "antigravity_work".into(),
        json!({"driver":"antigravity","config":{"setupMode":"managed"}}),
    );
    check(&state, "1 account");

    visual.update(|_, cx| {
        assert_eq!(super::maker(Service::Google, cx), "Google");
        cx.set_global(tern_ui::text::ChosenLocale(Some(tern_l10n::Locale::Korean)));
        assert_eq!(super::maker(Service::Google, cx), "Google");
    });
    publish_overview(&content, visual, &state);
    overview_count(visual, Service::Google, "Antigravity 계정", "계정 1개");
}

#[gpui_kit::test]
fn claude_overview_counts_listed_accounts_in_both_languages(cx: &mut TestAppContext) {
    use tern_providers::claude_shown::ShownAccounts;
    use tern_ui::text::ChosenLocale;

    let content = init(cx);
    let (_, visual) =
        cx.add_window_view(|window, cx| ProvidersView::new(content.clone(), minutes, window, cx));
    visual.simulate_resize(size(px(760.), px(820.)));
    let mut accounts = tern_providers::testing::claude_accounts(jiff::Timestamp::UNIX_EPOCH);
    let show = |visual: &mut gpui_kit::VisualTestContext, accounts: Vec<_>, loading, locale| {
        visual.update(|_, cx| {
            cx.set_global(ChosenLocale(Some(locale)));
            let shown = ShownAccounts {
                accounts,
                loading,
                ..Default::default()
            };
            content.update(cx, |content, cx| content.show_accounts(shown, cx));
        });
        visual.run_until_parked();
    };
    use tern_l10n::Locale::{English, Korean};
    show(visual, accounts.clone(), true, English);
    // Claude's local list is available even before there is a server.
    overview_count(visual, Service::Claude, "Claude Code accounts", "");
    show(visual, accounts.split_off(3), false, English);
    overview_count(visual, Service::Claude, "Claude Code accounts", "1 account");
    show(visual, accounts.clone(), false, English);
    overview_count(
        visual,
        Service::Claude,
        "Claude Code accounts",
        "3 accounts",
    );
    show(visual, accounts, false, Korean);
    overview_count(visual, Service::Claude, "Claude Code 계정", "계정 3개");
}

#[gpui_kit::test]
fn saved_chatgpt_selection_is_bound_to_the_row_and_keeps_the_active_account_on_failure(
    cx: &mut TestAppContext,
) {
    use crate::host::AccountRequest;
    use gpui_kit::base::test_support;
    use serde_json::json;
    let content = init(cx);
    let (view, cx) = cx.add_window_view(|window, cx| {
        let mut view = ProvidersView::new(content.clone(), minutes, window, cx);
        view.follow_page(page_of(Service::Codex), cx);
        view
    });
    cx.simulate_resize(size(px(960.), px(1000.)));
    let publish = |origin: &str, supported: bool, cx: &mut App| {
        let mut auth = json!({"instanceId":"codex","phase":"idle"});
        if supported {
            auth["accounts"] = json!([
                {"methodId":"chatgpt-profile:oaiapp_a","displayName":"same@example.test · Connection 1","active":true,"canSelect":false},
                {"methodId":"chatgpt-profile:oaiapp_b","displayName":"same@example.test · Connection 2","active":false,"canSelect":true}
            ]);
        }
        publish(
            &content,
            ProvidersState {
                origin: origin.into(),
                connected: true,
                providers: Some(tern_providers::testing::providers()),
                saved: [(
                    "codex".into(),
                    json!({"driver":"codex","enabled":true,"config":{"setupMode":"managed"}}),
                )]
                .into_iter()
                .collect(),
                setup: [(
                    "codex".into(),
                    super::SetupState {
                        auth: Some(serde_json::from_value(auth).unwrap()),
                        install: None,
                    },
                )]
                .into(),
                ..Default::default()
            },
            cx,
        );
    };
    let button = "select-chatgpt-codex-1";
    cx.update(|_, cx| {
        cx.global_mut::<Hears>().0 = |_, request, reply, cx| {
            let AccountRequest::Select(input, _) = request else {
                panic!("unexpected sign-in")
            };
            assert_eq!(input.instance_id, "codex");
            assert_eq!(input.method_id, "chatgpt-profile:oaiapp_b");
            record(cx);
            reply.send(Err("Selection failed".into())).unwrap();
        };
        publish("one", false, cx);
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        assert!(test_support::find(window, &[], &button.into()).is_none());
        publish("one", true, cx);
        let state = content.read(cx).providers().unwrap().clone();
        let server = AccountServer::new(&state, Some("codex"));
        let row = state.setup["codex"]
            .auth
            .as_ref()
            .unwrap()
            .accounts
            .as_ref()
            .unwrap()[1]
            .clone();
        let request = || {
            AccountRequest::Select(
                tern_protocol::provider_setup::AuthSelectAccountInput {
                    instance_id: "codex".into(),
                    method_id: row.method_id.clone(),
                },
                row.clone(),
            )
        };
        assert!(server.permits(&request(), cx));
        publish("one", false, cx);
        assert!(!server.permits(&request(), cx));
        publish("two", true, cx);
        assert!(!server.permits(&request(), cx));
    });
    cx.run_until_parked();
    let at = cx.update(|window, _| {
        test_support::find(window, &[], &button.into())
            .unwrap()
            .bounds()
            .center()
    });
    cx.simulate_click(at, Default::default());
    cx.run_until_parked();
    cx.update(|_, cx| {
        assert_eq!(cx.global::<Writes>().0.take(), ["two"]);
        assert!(!view.read(cx).busy.contains("codex"));
        assert!(view.read(cx).errors.contains_key("codex"));
        assert!(
            content.read(cx).providers().unwrap().setup["codex"]
                .auth
                .as_ref()
                .unwrap()
                .accounts
                .as_ref()
                .unwrap()[0]
                .active
        );
    });
}

#[gpui_kit::test]
fn adding_google_requests_a_managed_instance(cx: &mut TestAppContext) {
    use crate::host::AccountRequest;
    use serde_json::Value;

    struct Added(RefCell<Option<(String, Value)>>);
    impl Global for Added {}

    let content = init(cx);
    let (_, cx) = cx.add_window_view(|window, cx| Root::new(cx.new(|_| Empty), window, cx));
    cx.simulate_resize(size(px(960.), px(800.)));
    cx.update(|window, cx| {
        cx.set_global(Added(RefCell::new(None)));
        cx.global_mut::<Hears>().0 = |_, request, reply, cx| {
            let AccountRequest::Add(id, settings) = request else {
                panic!("expected a Google add request");
            };
            drop(reply);
            *cx.global::<Added>().0.borrow_mut() = Some((id, settings));
        };
        show(&content, "one", true, true, cx);
        let state = content.read(cx).providers().unwrap();
        add_account::open(AccountServer::new(state, None), Service::Google, window, cx);
    });
    cx.run_until_parked();
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    cx.update(|_, cx| {
        let (id, settings) = cx.global::<Added>().0.take().expect("add request");
        assert!(id.starts_with("antigravity_"));
        assert_eq!(settings["driver"], "antigravity");
        assert_eq!(settings["config"]["setupMode"], "managed");
    });
}

#[test]
fn missing_google_mode_uses_server_default_for_removal() {
    let id = "antigravity_work";
    let mut state = ProvidersState::default();
    state.saved.insert(
        id.into(),
        serde_json::json!({"driver":"antigravity","config":{}}),
    );
    assert!(state.removes_google_profile(id));
    state.local = true;
    assert!(!state.removes_google_profile(id));
    state.saved.get_mut(id).unwrap()["config"]["setupMode"] = serde_json::json!("managed");
    assert!(state.removes_google_profile(id));
}

#[gpui_kit::test]
fn managing_a_saved_accounts_usage_opens_only_the_official_url(cx: &mut TestAppContext) {
    use gpui_kit::base::test_support;
    use serde_json::json;
    use tern_protocol::usage_limits::CHATGPT_USAGE_URL;

    let content = init(cx);
    let (_, visual) = cx.add_window_view(|window, cx| {
        let mut view = ProvidersView::new(content.clone(), minutes, window, cx);
        view.follow_page(page_of(Service::Codex), cx);
        view
    });
    visual.simulate_resize(size(px(680.), px(1100.)));
    visual.update(|_, cx| {
        publish(&content, ProvidersState {
            connected: true,
            providers: Some(tern_providers::testing::providers()),
            saved: [("codex".into(), json!({"driver":"codex","config":{"setupMode":"managed"}}))]
                .into_iter().collect(),
            setup: [("codex".into(), super::SetupState {
                auth: Some(serde_json::from_value(json!({
                    "instanceId":"codex","phase":"idle",
                    "accounts":[{"methodId":"fake","displayName":"private@example.invalid · Connection 2","active":false,"canSelect":true}]
                })).unwrap()),
                install: None,
            })].into(),
            ..Default::default()
        }, cx);
    });
    visual.run_until_parked();
    let point = visual.update(|window, _| {
        let button =
            test_support::find(window, &[], &"manage-chatgpt-usage-codex-0".into()).unwrap();
        let label = button.label().unwrap();
        assert!(label.contains("Connection 2") && label.contains("your browser"));
        assert!(!label.contains("private@"));
        button.bounds().center()
    });
    visual.simulate_click(point, Default::default());
    visual.run_until_parked();
    assert_eq!(cx.opened_url().as_deref(), Some(CHATGPT_USAGE_URL));
    cx.update(|cx| assert!(cx.global::<Writes>().0.borrow().is_empty()));
}

/// The server has one time for all accounts of an agent, so one card alone asks for it.
#[gpui_kit::test]
fn an_agents_page_has_the_time_its_turns_are_stopped_after_once(cx: &mut TestAppContext) {
    let content = init(cx);
    cx.update(|cx| {
        cx.set_global(crate::prefs::Prefs {
            auto_switch_claude: false,
            claude_return_to_higher: false,
            save_auto_switch_claude: |_, _| {},
            save_claude_return_to_higher: |_, _| {},
        })
    });
    let (root, cx) = cx.add_window_view(|window, cx| {
        let view = cx.new(|cx| ProvidersView::new(content.clone(), minutes, window, cx));
        Root::new(view, window, cx)
    });
    let view = root.read_with(cx, |root, _| root.view().clone());
    let view = view.downcast::<ProvidersView>().unwrap();
    cx.simulate_resize(size(px(960.), px(3000.)));
    let agy = serde_json::json!({ "driver": "antigravity", "config": { "setupMode": "managed" } });
    let registry = serde_json::json!({
        "driver": "acpRegistry", "config": { "agentId": "antigravity-acp" },
    });
    let none = || Vec::new();
    for (service, saved, asked) in [
        (Service::Codex, none(), 0),
        (Service::Claude, none(), 1),
        // Not added yet.
        (Service::Google, none(), 0),
        (Service::Google, vec![("antigravity", agy.clone())], 1),
        (
            Service::Google,
            vec![("antigravity", agy.clone()), ("work", agy)],
            1,
        ),
        // Its agent from the registry has no such limit.
        (Service::Google, vec![("registry", registry)], 0),
    ] {
        let saved: serde_json::Map<_, _> = saved
            .into_iter()
            .map(|(id, entry)| (id.to_owned(), entry))
            .collect();
        cx.update(|window, cx| {
            let state = ProvidersState {
                origin: "one".into(),
                connected: true,
                providers: Some(Vec::new()),
                saved: saved.clone(),
                ..Default::default()
            };
            publish(&content, state, cx);
            view.update(cx, |view, cx| {
                view.focus_page(window, cx);
                view.follow_page(page_of(service), cx);
            });
            window.refresh();
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            ASKED.set(0);
            window.draw(cx).clear(cx);
        });
        assert_eq!(ASKED.get(), asked, "{service:?} with {:?}", saved.keys());
    }
}

#[gpui_kit::test]
fn local_agents_open_their_own_page_and_leave_it_when_removed(cx: &mut TestAppContext) {
    use gpui_kit::base::test_support::find;
    use serde_json::json;

    let content = init(cx);
    let (view, visual) =
        cx.add_window_view(|window, cx| ProvidersView::new(content.clone(), minutes, window, cx));
    visual.update(|_, cx| opens_what_is_asked(&view, cx));
    visual.simulate_resize(size(px(760.), px(820.)));
    let mut state = ProvidersState {
        origin: "test".into(),
        local: true,
        connected: true,
        providers: Some(Vec::new()),
        ..Default::default()
    };
    for id in ["first", "second"] {
        state.saved.insert(
            id.into(),
            json!({
                "driver":"acpRegistry", "displayName":"Oh My Pi", "enabled":false,
                "config":{"source":"local","commandPath":"/fake/omp"}
            }),
        );
    }
    publish_overview(&content, visual, &state);
    let click = |visual: &mut gpui_kit::VisualTestContext, id: &'static str| {
        let at =
            visual.update(|window, _| find(window, &[], &id.into()).unwrap().bounds().center());
        visual.simulate_click(at, Default::default());
        visual.run_until_parked();
    };
    visual.update(|window, _| {
        let first = find(window, &[], &"local-agent-first".into()).unwrap();
        let row = find(window, &[], &"local-agent-second".into()).unwrap();
        let built_in = find(window, &[], &"accounts-claudeAgent".into()).unwrap();
        assert!(built_in.bounds().origin.y < first.bounds().origin.y);
        assert!(first.bounds().origin.y < row.bounds().origin.y);
        assert!(find(window, &[], &"acp-add".into()).is_some());
        assert_eq!(row.role(), Some(gpui_kit::Role::Button));
        assert!(row.label().unwrap().starts_with("Oh My Pi. "));
        assert!(find(window, &[], &"acp-edit-second".into()).is_none());
    });
    click(visual, "local-agent-second");
    visual.update(|window, _| {
        assert!(find(window, &[], &"acp-edit-second".into()).is_some());
        assert!(find(window, &[], &"acp-edit-first".into()).is_none());
        assert!(find(window, &[], &"acp-add".into()).is_none());
    });
    click(visual, "back-to-providers");
    click(visual, "local-agent-first");
    state.saved.remove("first");
    publish_overview(&content, visual, &state);
    visual.update(|window, _| {
        assert!(find(window, &[], &"local-agent-second".into()).is_some());
        assert!(find(window, &[], &"local-agent-first".into()).is_none());
    });
    click(visual, "local-agent-second");
    state.local = false;
    publish_overview(&content, visual, &state);
    visual.update(|window, _| {
        assert!(find(window, &[], &"local-agent-second".into()).is_none());
        assert!(find(window, &[], &"acp-edit-second".into()).is_none());
        assert!(find(window, &[], &"accounts-codex".into()).is_some());
        assert!(find(window, &[], &"acp-add".into()).is_none());
    });
}

/// Esc left a focus ring on the row of the agent whose page it closed, so the
/// row looked as if it were still selected.
#[gpui_kit::test]
fn going_back_to_the_list_with_a_key_shows_no_ring_until_the_focus_moves(cx: &mut TestAppContext) {
    use gpui_kit::base::test_support::find;
    use gpui_kit::component::ActiveTheme as _;
    use gpui_kit::{KeyUpEvent, Keystroke, VisualTestContext};
    use serde_json::json;

    /// Presses a button that has the focus, which acts as the key comes up.
    fn press_enter(visual: &mut VisualTestContext) {
        visual.simulate_keystrokes("enter");
        let keystroke = Keystroke::parse("enter").unwrap();
        visual.simulate_event(KeyUpEvent { keystroke });
    }

    /// Whether a ring is drawn, and that `id` is the control that has the focus.
    fn ring_on(id: &'static str, visual: &mut VisualTestContext) -> bool {
        visual.run_until_parked();
        visual.update(|window, cx| {
            let control = find(window, &[], &id.into()).unwrap();
            assert_eq!(control.focused(), Some(true), "{id}");
            // The band around a button is a paler shade of the ring's color.
            let ring = cx.theme().ring.alpha(1.);
            window
                .painted_quads()
                .iter()
                .any(|quad| quad.border_color.alpha(1.) == ring)
        })
    }

    let content = init(cx);
    let mut view = None;
    let (_, visual) = cx.add_window_view(|window, cx| {
        let providers = cx.new(|cx| ProvidersView::new(content.clone(), minutes, window, cx));
        view = Some(providers.clone());
        Root::new(providers, window, cx)
    });
    let view = view.unwrap();
    visual.update(|_, cx| opens_what_is_asked(&view, cx));
    visual.simulate_resize(size(px(760.), px(820.)));
    let mut state = ProvidersState {
        origin: "test".into(),
        local: true,
        connected: true,
        providers: Some(tern_providers::testing::providers()),
        ..Default::default()
    };
    state.saved.insert(
        "agent".into(),
        json!({
            "driver":"acpRegistry", "displayName":"Fake agent", "enabled":false,
            "config":{"source":"local","commandPath":"/fake/agent"}
        }),
    );
    publish_overview(&content, visual, &state);

    // Each row, with the control that Tab goes to from it and the key that
    // comes back from there.
    for (row, neighbor, there, back) in [
        ("accounts-codex", "accounts-claudeAgent", "tab", "shift-tab"),
        (
            "local-agent-agent",
            "accounts-antigravity",
            "shift-tab",
            "tab",
        ),
    ] {
        for opened_with_pointer in [true, false] {
            for back_button in [false, true] {
                if opened_with_pointer {
                    let at = visual.update(|window, _| {
                        find(window, &[], &row.into()).unwrap().bounds().center()
                    });
                    visual.simulate_click(at, Default::default());
                    assert!(!ring_on("back-to-providers", visual), "{row}");
                } else {
                    // The row still has the focus from going back before.
                    press_enter(visual);
                    assert!(ring_on("back-to-providers", visual), "{row}");
                }
                if back_button {
                    press_enter(visual);
                } else {
                    // The settings page takes Esc and asks the view to go back.
                    visual.simulate_keystrokes("escape");
                    visual.update(|window, cx| {
                        view.update(cx, |view, cx| view.back_to_overview(window, cx));
                    });
                }
                let case = format!("{row}, {opened_with_pointer}, {back_button}");
                assert!(!ring_on(row, visual), "{case}");
                visual.simulate_keystrokes(there);
                assert!(ring_on(neighbor, visual), "{case}");
                visual.simulate_keystrokes(back);
                assert!(ring_on(row, visual), "{case}");
            }
        }
    }
}

#[gpui_kit::test]
fn local_agent_grips_move_only_the_local_display_order(cx: &mut TestAppContext) {
    use crate::prefs::AccountOrderPrefs;
    use gpui_kit::base::test_support::find;
    use serde_json::json;

    let content = init(cx);
    cx.update(|cx| {
        cx.set_global(AccountOrderPrefs {
            orders: Default::default(),
            save: |orders, cx| {
                cx.global_mut::<AccountOrderPrefs>().orders = orders.into();
                Ok(())
            },
        })
    });
    let (_, visual) =
        cx.add_window_view(|window, cx| ProvidersView::new(content.clone(), minutes, window, cx));
    visual.simulate_resize(size(px(760.), px(820.)));
    let mut state = ProvidersState {
        origin: "test".into(),
        local: true,
        connected: true,
        providers: Some(Vec::new()),
        ..Default::default()
    };
    let agent = json!({
        "driver":"acpRegistry","displayName":"Same name","enabled":false,
        "config":{"source":"local","commandPath":"/fake/omp"}
    });
    state
        .saved
        .insert("codex".into(), json!({"driver":"codex"}));
    state.saved.insert(
        "remote".into(),
        json!({"driver":"acpRegistry","config":{"source":"registry"}}),
    );
    state.saved.insert("z".into(), agent.clone());
    let grip = "reorder-acpRegistry/local-z";
    publish_overview(&content, visual, &state);
    assert!(visual.debug_bounds(grip).is_none());
    state.saved.insert("a".into(), agent.clone());
    publish_overview(&content, visual, &state);
    let point = visual.debug_bounds(grip).unwrap().center();
    assert!(
        visual
            .debug_bounds("reorder-acpRegistry/local-codex")
            .is_none()
    );
    let check = |visual: &mut gpui_kit::VisualTestContext, expected: &[&str]| {
        visual.update(|window, cx| {
            let state = content.read(cx).providers().unwrap();
            assert_eq!(super::order::local_agents(state, cx), expected);
            assert!(find(window, &[], &"back-to-providers".into()).is_none());
            assert!(cx.global::<Writes>().0.borrow().is_empty());
        });
    };
    visual.simulate_click(point, Default::default());
    visual.simulate_keystrokes("up");
    check(visual, &["z", "a"]);
    visual.simulate_keystrokes("down down");
    check(visual, &["a", "z"]);
    visual.simulate_keystrokes("up");
    check(visual, &["z", "a"]);
    visual.simulate_keystrokes("down");
    check(visual, &["a", "z"]);
    state.saved["z"]["displayName"] = json!("Renamed");
    state.saved.insert("new".into(), agent);
    publish_overview(&content, visual, &state);
    check(visual, &["a", "z", "new"]);
    state.origin = "another".into();
    publish_overview(&content, visual, &state);
    check(visual, &["z", "a", "new"]);
    state.origin = "test".into();
    state.saved.shift_remove("z");
    publish_overview(&content, visual, &state);
    check(visual, &["a", "new"]);
    state.local = false;
    publish_overview(&content, visual, &state);
    check(visual, &[]);
}

#[gpui_kit::test]
fn a_terminal_action_expires_when_the_server_or_configured_cli_changes(cx: &mut TestAppContext) {
    cx.update(|cx| {
        let content = cx.new(|_| Content::default());
        let mut state = ProvidersState {
            connected: true,
            local: true,
            origin: "fake-local".into(),
            providers: Some(tern_providers::testing::providers()),
            ..Default::default()
        };
        for service in [Service::Codex, Service::Google] {
            let id = service.driver();
            state.saved.insert(
                id.into(),
                serde_json::json!({
                    "driver": id, "config": {"binaryPath": "first"}
                }),
            );
            publish(&content, state.clone(), cx);
            let target = |cx: &App| {
                AccountServer::local_agent(content.read(cx).providers().unwrap(), Some(id))
            };
            let old = target(cx);
            assert!(old.current(cx).is_some());
            state.saved[id]["config"]["binaryPath"] = "second".into();
            publish(&content, state.clone(), cx);
            assert!(old.current(cx).is_none());
            let current = target(cx);
            publish(
                &content,
                ProvidersState {
                    local: false,
                    origin: "fake-remote".into(),
                    ..state.clone()
                },
                cx,
            );
            assert!(current.current(cx).is_none());
            assert!(target(cx).current(cx).is_none());
        }
    });
}

#[gpui_kit::test]
fn a_picked_binary_is_saved_on_the_server_its_dialog_opened_on(cx: &mut TestAppContext) {
    /// What was saved, with the server it was saved on.
    struct Saved(RefCell<Vec<(&'static str, serde_json::Value)>>);
    impl Global for Saved {}

    let content = init(cx);
    cx.update(|cx| cx.set_global(Saved(RefCell::default())));
    let shown = |origin: &'static str| ProvidersState {
        origin: origin.into(),
        connected: true,
        providers: Some(Vec::new()),
        saved: [(
            "codex".to_owned(),
            serde_json::json!({ "driver": "codex", "displayName": origin }),
        )]
        .into_iter()
        .collect(),
        asks: Sends::heard_by(move |ask, cx| {
            let ServerAsk::SaveInstance { settings, .. } = ask else {
                panic!("nothing else is asked");
            };
            cx.global::<Saved>().0.borrow_mut().push((origin, settings));
        }),
        ..Default::default()
    };
    let show = |origin, cx: &mut App| {
        content.update(cx, |content, cx| {
            content.show_providers(Some(shown(origin)), cx);
        });
    };
    let (view, cx) =
        cx.add_window_view(|window, cx| ProvidersView::new(content.clone(), minutes, window, cx));
    for (then, field) in [("two", ""), ("one", "picked")] {
        cx.update(|window, cx| {
            show("one", cx);
            view.update(cx, |view, cx| {
                view.choose_path(Service::Codex, window, cx);
            });
        });
        cx.update(|_, cx| show(then, cx));
        cx.simulate_path_prompt_response(|_| Some(vec!["picked".into()]));
        cx.run_until_parked();
        cx.update(|_, cx| {
            let saved = cx.global::<Saved>().0.take();
            let [(origin, settings)] = &saved[..] else {
                panic!("it is saved once: {saved:?}");
            };
            assert_eq!(*origin, "one");
            assert_eq!(settings["displayName"], "one");
            assert_eq!(settings["config"]["binaryPath"], "picked");
            // The field is that of the server on screen.
            let typed = &view.read(cx).paths[super::slot(Service::Codex)];
            assert_eq!(typed.read(cx).value(), field);
        });
    }
}
