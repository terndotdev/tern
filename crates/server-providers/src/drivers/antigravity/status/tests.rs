use super::*;

fn ready() -> Probe {
    Probe::Ready {
        version: Some("1.5.12".into()),
        invalidated_version: None,
    }
}

fn thinking(current: &str) -> Value {
    json!({
        "id": "thought", "name": "Thinking", "category": "thought_level", "type": "select",
        "currentValue": current,
        "options": [{ "value": "low", "name": "Low" }, { "value": "high", "name": "High" }],
    })
}

fn setup(current: &str, levels: Option<&str>) -> Value {
    let mut config = vec![json!({
        "id": "model", "name": "Model", "category": "model", "type": "select",
        "currentValue": current,
        "options": [
            { "value": "flash", "name": "Gemini" },
            { "group": "More", "options": [
                { "value": "pro", "name": "Gemini" },
                { "value": "flash", "name": "Again" },
                { "value": " ", "name": "Blank" },
            ] },
        ],
    })];
    config.extend(levels.map(thinking));
    json!({ "configOptions": config, "modes": { "currentModeId": "default", "availableModes": [
        { "id": "default", "name": "Default" }, { "id": "auto", "name": "Auto" },
    ] } })
}

fn signed_in(status: &Status) {
    let before = status.revision();
    let initialize = json!({ "agentInfo": { "version": "1.5.12" } });
    status.session_started(
        &initialize,
        &setup("flash", Some("high")),
        None,
        false,
        true,
        before,
    );
}

#[test]
fn a_session_lists_its_models_with_the_default_alias_and_labels_shared_names() {
    let status = Status::new(true, "oauth-personal", "Google account", None);
    signed_in(&status);
    let draft = status.draft();
    assert_eq!(draft["status"], "ready");
    assert_eq!(
        draft["auth"],
        json!({ "status": "authenticated", "type": "oauth-personal", "label": "Google account" })
    );
    assert_eq!(draft["version"], "1.5.12");
    let models = draft["models"].as_array().unwrap();
    assert_eq!(models.len(), 2);
    assert_eq!(models[0]["name"], "Gemini");
    assert_eq!(models[0]["isDefault"], true);
    assert_eq!(models[0]["aliases"], json!(["antigravity-default"]));
    assert_eq!(models[1]["name"], "Gemini (pro)");
    assert!(models[1].get("isDefault").is_none());
    // The selected model reports its levels; another has none known yet.
    let levels = &models[0]["capabilities"]["optionDescriptors"][0];
    assert_eq!(levels["type"], "select");
    assert_eq!(levels["currentValue"], "high");
    assert_eq!(
        models[1]["capabilities"],
        json!({ "optionDescriptors": [] })
    );
    assert_eq!(
        draft["supportedRuntimeModes"],
        json!([
            "approval-required",
            "auto-accept-edits",
            "auto",
            "full-access"
        ])
    );
}

#[test]
fn a_catalog_probe_sets_a_models_levels_and_a_session_only_moves_its_level() {
    let status = Status::new(true, "oauth-personal", "Google account", None);
    signed_in(&status);
    let catalog = setup("pro", Some("low"))
        .get("configOptions")
        .cloned()
        .unwrap();
    assert!(status.config_options_updated(catalog.as_array().unwrap(), true));
    let level = |status: &Status, slug: &str| {
        let models = status.draft()["models"].clone();
        models
            .as_array()
            .unwrap()
            .iter()
            .find(|model| model["slug"] == slug)
            .unwrap()["capabilities"]["optionDescriptors"][0]["currentValue"]
            .clone()
    };
    assert_eq!(level(&status, "pro"), "low");
    // A session's own update keeps the probe's level for the model, while its options last.
    let live = setup("pro", Some("high"))
        .get("configOptions")
        .cloned()
        .unwrap();
    status.config_options_updated(live.as_array().unwrap(), false);
    let mut inner = status.lock();
    assert_eq!(
        inner.thinking["pro"].as_ref().unwrap()["currentValue"],
        "low"
    );
    // A model a probe never selected stays unknown to a session's update.
    inner.thinking.remove("flash");
    drop(inner);
    let flash = setup("flash", Some("high"))
        .get("configOptions")
        .cloned()
        .unwrap();
    status.config_options_updated(flash.as_array().unwrap(), false);
    assert!(!status.lock().thinking.contains_key("flash"));
}

#[test]
fn a_check_keeps_what_sessions_proved_and_holds_a_failure_back_from_a_ready_status() {
    let status = Status::new(true, "oauth-personal", "Google account", None);
    signed_in(&status);
    // A managed probe knows no version of an external runtime.
    let unknown = Probe::Ready {
        version: None,
        invalidated_version: None,
    };
    let checked = status.apply_check(status.revision(), &unknown, true, false);
    assert_eq!(checked["version"], "1.5.12");
    assert_eq!(checked["status"], "ready");
    assert!(checked.get("message").is_none());
    let failed = Probe::Setup {
        operation: "resolve".into(),
        detail:
            "The managed Antigravity runtime changed on disk. Reinstall it in Antigravity setup."
                .into(),
    };
    let held = status.apply_check(status.revision(), &failed, false, true);
    assert_eq!(held["status"], "error");
    assert_eq!(
        held["installed"], false,
        "a changed release counts as missing"
    );
    assert_eq!(
        status.draft()["status"],
        "ready",
        "a periodic failure is held back"
    );
    status.apply_check(status.revision(), &failed, false, false);
    assert_eq!(status.draft()["models"], json!([]));
    // A version a changed file no longer has is forgotten.
    let invalidated = Probe::Ready {
        version: None,
        invalidated_version: Some("1.5.12".into()),
    };
    assert_eq!(
        status.apply_check(status.revision(), &invalidated, false, false)["version"],
        Value::Null
    );
}

#[test]
fn a_sign_out_during_a_check_or_a_session_wins() {
    let status = Status::new(true, "gemini-api-key", "Gemini API key", None);
    let before = status.revision();
    status.clear_account();
    // The check that started before the sign-out does not overwrite it.
    status.apply_check(before, &ready(), true, false);
    let draft = status.draft();
    assert_eq!(
        draft["message"],
        "Connect with Gemini API key to use Antigravity and load models."
    );
    assert_eq!(
        draft["auth"],
        json!({ "status": "unauthenticated", "type": "gemini-api-key", "label": "Gemini API key" })
    );
    // A session that started on the old sign-in is ignored.
    let initialize = json!({ "agentInfo": { "version": "1.5.12" } });
    assert!(
        status
            .session_started(
                &initialize,
                &setup("flash", None),
                None,
                false,
                true,
                before
            )
            .is_none()
    );
    assert_eq!(status.draft()["auth"]["status"], "unauthenticated");
    let timed_out = status.apply_check(
        status.revision(),
        &Probe::TimedOut { seconds: 90 },
        false,
        false,
    );
    assert_eq!(
        timed_out["message"],
        "Antigravity did not respond to its local health check within 90 seconds."
    );
}

#[test]
fn folder_entries_keep_their_commands_and_stay_pending_until_scanned() {
    let status = Status::new(true, "oauth-personal", "Google account", None);
    signed_in(&status);
    let commands = [
        json!({ "name": "goal", "description": " Set a goal ", "input": { "hint": " " } }),
        json!({ "name": "goal" }),
    ];
    assert!(status.available_commands(&commands, Some("/work")));
    let draft = status.draft();
    assert_eq!(
        draft["slashCommands"],
        json!([{ "name": "goal", "description": "Set a goal" }])
    );
    let entry = &draft["workspaceSnapshots"][0];
    assert_eq!(entry["cwd"], "/work");
    assert_eq!(entry["slashCommandsPending"], true);
    let initialize = json!({});
    status.session_started(
        &initialize,
        &setup("flash", None),
        Some("/work"),
        true,
        true,
        status.revision(),
    );
    let entries = status.draft()["workspaceSnapshots"].clone();
    assert_eq!(entries.as_array().unwrap().len(), 1);
    assert_eq!(entries[0]["slashCommands"][0]["name"], "goal");
}

#[test]
fn a_folder_nobody_scanned_yet_has_the_machines_skills() {
    let status = Status::new(true, "oauth-personal", "Google account", None);
    signed_in(&status);
    let skills = |name: &str| vec![json!({ "name": name, "enabled": true })];
    status.set_skills(skills("review"));
    let commands = [json!({ "name": "goal" })];
    assert!(status.available_commands(&commands, Some("/new")));
    // The registry scanned this one.
    let scanned = json!({ "cwd": "/scanned", "skills": skills("deploy") });
    if let Some(entries) = status.lock().draft["workspaceSnapshots"].as_array_mut() {
        entries.push(scanned);
    }

    for name in ["review", "notes"] {
        status.set_skills(skills(name));
        let draft = status.draft();
        assert_eq!(draft["skills"], json!(skills(name)));
        assert_eq!(
            draft["workspaceSnapshots"][1]["skills"],
            json!(skills("deploy"))
        );
        assert_eq!(
            draft["workspaceSnapshots"][0]["skills"],
            json!(skills(name))
        );
    }
}
