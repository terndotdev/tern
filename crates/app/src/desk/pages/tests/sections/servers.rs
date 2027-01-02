//! Which server what opened on a section goes to.

use tern_backend::{Event, RecordedCall};
use tern_protocol::server::UPDATE_SETTINGS;

use super::*;

/// A section that lists what the user made, one of which is open in a dialog.
struct Listing {
    section: &'static str,
    /// Its part of the settings.
    field: &'static str,
    /// The menu of a row and what saves the form.
    menu: &'static str,
    save: &'static str,
}

const LISTINGS: [Listing; 3] = [
    Listing {
        section: "Hooks",
        field: "customHooks",
        menu: "hook-menu-one",
        save: "hook-save",
    },
    Listing {
        section: "Skills",
        field: "customSkills",
        menu: "skill-menu-one",
        save: "skill-save",
    },
    Listing {
        section: "McpServers",
        field: "mcpServers",
        menu: "mcp-server-menu-one",
        save: "mcp-server-save",
    },
];

/// A server with one of each.
fn config() -> Event {
    let config = json!({
        "providers": [{
            "instanceId": "claudeAgent", "driver": "claudeAgent", "enabled": true,
            "installed": true, "status": "ready", "models": [], "receivesCustomHooks": true,
        }],
        "settings": {
            "customHooks": { "one": { "event": "beforeTool", "command": "true", "timeout": 5 } },
            "customSkills": { "one": { "description": "One", "instructions": "Do it." } },
            "mcpServers": { "one": { "transport": { "type": "stdio", "command": "one" } } },
        },
        "environment": {
            "environmentId": "one",
            "capabilities": { "customHooks": true, "customSkills": true },
        },
    });
    Event::Config(serde_json::from_value(config).unwrap())
}

/// The fields of the settings that the server was asked to change, and how each.
fn changed(calls: Vec<RecordedCall>) -> Vec<serde_json::Value> {
    let changes = calls.into_iter();
    let changes = changes.filter(|call| call.method == UPDATE_SETTINGS);
    changes.map(|call| call.input["patch"].clone()).collect()
}

#[test]
fn a_dialog_changes_the_server_it_opened_on() {
    run("sections::servers::dialog_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn dialog_in_scratch(cx: &mut TestAppContext) {
    let mut desk = Scene::new(cx);
    let (home, mut at_home) = Backend::record_calls();
    let (other, mut at_other) = Backend::record_calls();
    desk.act(|this, _, cx| {
        this.answer_by(home);
        this.receive(&server(SERVER), config(), cx);
        this.switch_to(&server(OTHER), cx);
        this.answer_by(other);
        this.receive(&server(OTHER), config(), cx);
    });
    desk.open_settings();
    let to = |desk: &mut Scene, key: &str| {
        desk.act(|this, _, cx| this.switch_to(&server(key), cx));
    };
    for listing in LISTINGS {
        let Listing {
            section,
            field,
            menu,
            save,
        } = listing;
        to(&mut desk, SERVER);
        desk.press(format!("settings-section-{section}").leak());
        at_home();

        // Deleting is the last of the menu, and editing the first.
        desk.click(menu);
        desk.cx.simulate_keystrokes("up enter");
        draw(desk.cx);
        to(&mut desk, OTHER);
        desk.cx.simulate_keystrokes("enter");
        draw(desk.cx);
        assert_eq!(changed(at_home()), [json!({ field: { "one": null } })]);

        to(&mut desk, SERVER);
        desk.click(menu);
        desk.cx.simulate_keystrokes("down enter");
        draw(desk.cx);
        to(&mut desk, OTHER);
        desk.click(save);
        let saved = changed(at_home());
        assert_eq!(saved.len(), 1, "{section}");
        assert!(saved[0][field]["one"].is_object(), "{section}");

        assert_eq!(changed(at_other()), [] as [serde_json::Value; 0]);
        desk.act(|_, window, cx| window.close_all_dialogs(cx));
    }
}
