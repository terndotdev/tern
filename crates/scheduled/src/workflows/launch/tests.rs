use jiff::Timestamp;

use super::*;
use crate::testing::{PROJECT, startable, workflow_library};

fn model(driver: &str, slug: &str) -> ModelChoice {
    ModelChoice {
        instance_id: driver.into(),
        provider: driver.into(),
        driver: Some(driver.into()),
        slug: slug.into(),
        name: slug.into(),
        short_name: slug.into(),
        is_legacy: false,
        runtime_modes: None,
        plan_mode: true,
        options: Vec::new(),
    }
}

/// What a person fills in to start `workflow` of the server the tests know.
fn filled(workflow: &str) -> Filled {
    let now = Timestamp::UNIX_EPOCH;
    Filled::new(startable(&workflow_library(now), workflow, now).unwrap())
}

/// The model of each agent, by its slug, with `models` to pick from.
fn picked(filled: &Filled, models: &[ModelChoice], own: Option<&ModelChoice>) -> Vec<String> {
    let offered = Offered {
        models,
        own: own.map(ModelChoice::selection),
        select: &ModelChoice::selection,
    };
    let agents = filled.agents(&offered).into_iter();
    let slug = |agent: Option<ModelSelection>| match agent {
        Some(agent) => agent.0["model"].as_str().unwrap().to_owned(),
        None => "none".to_owned(),
    };
    agents.map(|(_, agent)| slug(agent)).collect()
}

/// The input of a run with `agents` that all are the same.
fn input(filled: &Filled, text: &[(&str, &str)]) -> Result<Map<String, Value>, Missing> {
    let model = model("codex", "gpt-5").selection();
    let agents = agents(filled.startable().template());
    let agents: Vec<_> = agents
        .map(|input| (input.name.as_str(), Some(model.clone())))
        .collect();
    let project = ProjectId("project-1".into());
    filled.input(Some(&project), &agents, |input| {
        let written = text.iter().find(|(name, _)| *name == input);
        written.map_or_else(String::new, |(_, text)| (*text).to_owned())
    })
}

#[test]
fn the_second_of_two_comes_from_another_provider_where_there_is_one() {
    let gpt = model("codex", "gpt-5");
    let mini = model("codex", "gpt-5-mini");
    let old = ModelChoice {
        is_legacy: true,
        ..model("claudeAgent", "opus-3")
    };
    let opus = model("claudeAgent", "opus");
    let filled = filled("second-opinion");
    let picked = |models: &[ModelChoice]| picked(&filled, models, Some(&gpt));
    let all = [mini.clone(), gpt.clone(), old.clone(), opus];
    // The third compares, as the project's own model.
    assert_eq!(picked(&all), ["gpt-5", "opus", "gpt-5"]);
    let codex = [gpt.clone(), old, mini];
    assert_eq!(picked(&codex), ["gpt-5", "gpt-5-mini", "gpt-5"]);
    assert_eq!(picked(&codex[..1]), ["gpt-5"; 3]);
    assert_eq!(picked(&[]), ["none"; 3]);
}

#[test]
fn a_definitions_own_agents_come_first_and_one_that_cannot_run_is_left_to_the_user() {
    let mut filled = filled("custom/release-notes");
    let (own, opus) = (model("codex", "gpt-5.4"), model("claudeAgent", "opus"));
    let all = [opus.clone(), own];
    assert_eq!(picked(&filled, &all, Some(&opus)), ["gpt-5.4", "opus"]);
    assert_eq!(picked(&filled, &all[..1], Some(&opus)), ["none", "opus"]);
    filled.pick_agent("fixer", opus.selection());
    assert_eq!(picked(&filled, &all, Some(&opus)), ["opus", "opus"]);
}

#[test]
fn an_agent_is_offered_only_where_it_has_the_access_modes_of_the_steps() {
    let edits_only = ModelChoice {
        runtime_modes: Some(vec!["auto-accept-edits".into(), "full-access".into()]),
        ..model("other", "edits")
    };
    let models = [edits_only.clone(), model("codex", "gpt-5")];
    let definition = filled("custom/release-notes");
    let fitting = |input: &str| definition.startable().fitting(input, &models);
    assert_eq!(fitting("fixer"), models);
    assert_eq!(fitting("reviewer"), models[1..]);
    // The project's own model does not review when it cannot be kept to reading.
    assert_eq!(
        picked(&definition, &models, Some(&edits_only)),
        ["none", "gpt-5"]
    );
}

#[test]
fn the_steps_of_terns_own_are_told_by_the_models_they_were_planned_with() {
    let step = |model: &str, mode: &str| {
        json!({
            "name": mode, "kind": "agent", "next": [],
            "modelSelection": {"instanceId": "codex", "model": model, "options": []},
            "access": {"runtimeMode": mode, "publishes": false},
        })
    };
    let steps = [
        step("one", "auto-accept-edits"),
        step("two", "approval-required"),
    ];
    let plan: WorkflowPlan = serde_json::from_value(json!({"start": [], "steps": steps})).unwrap();
    let template = filled("implement-review").startable.template;
    let needs = |implements: &str, reviews: &str| {
        let given = json!({
            "implementationModel": {"instanceId": "codex", "model": implements},
            "reviewModel": {"instanceId": "codex", "model": reviews},
        });
        let given = given.as_object().unwrap();
        let startable = Startable::built_in(template.clone(), given, &plan);
        let modes = |input: &str| startable.modes[input].iter().cloned().collect::<Vec<_>>();
        [modes("implementationModel"), modes("reviewModel")].map(|modes| modes.join(" "))
    };
    assert_eq!(
        needs("one", "two"),
        ["auto-accept-edits", "approval-required"]
    );
    let plan_of_one = json!({
        "start": [],
        "steps": [step("one", "auto-accept-edits"), step("one", "approval-required")],
    });
    let plan: WorkflowPlan = serde_json::from_value(plan_of_one).unwrap();
    let given = json!({"implementationModel": {"instanceId": "codex", "model": "one"}});
    let startable = Startable::built_in(template.clone(), given.as_object().unwrap(), &plan);
    let either = &startable.modes["implementationModel"];
    assert_eq!(either.len(), 2, "either step can be the input's");
}

#[test]
fn a_run_works_in_the_picked_project_or_where_the_user_came_from() {
    let mut filled = filled("second-opinion");
    let [app, docs, gone] = ["app", "docs", "gone"].map(|id| ProjectId(id.into()));
    let listed = [app.clone(), docs.clone()];
    let project = |filled: &Filled, current: Option<&ProjectId>| {
        filled.project(listed.iter(), current).cloned()
    };
    assert_eq!(project(&filled, None), Some(app.clone()));
    assert_eq!(project(&filled, Some(&docs)), Some(docs.clone()));
    assert_eq!(project(&filled, Some(&gone)), Some(app));
    filled.pick_project(docs.clone());
    assert_eq!(project(&filled, None), Some(docs));
    // The one picked was deleted: no other takes its place unasked.
    filled.pick_project(gone);
    assert_eq!(project(&filled, None), None);
}

#[test]
fn what_the_server_would_refuse_is_not_sent() {
    let filled = filled("custom/release-notes");
    let missing = |text: &[(&str, &str)]| input(&filled, text).unwrap_err();
    let brief = |why| Missing {
        input: "brief".into(),
        why,
    };
    assert_eq!(missing(&[("brief", " \n")]), brief(Why::Empty));
    // The server counts UTF-16 units, two for each of these.
    let longest = "🦀".repeat(4_000);
    assert!(input(&filled, &[("brief", &longest)]).is_ok());
    let longer = format!("{longest}!");
    assert_eq!(missing(&[("brief", &longer)]), brief(Why::TooLong(8_000)));
    // What can be left out is not too long all the same.
    let base = "b".repeat(201);
    let missing = missing(&[("brief", "Fix it"), ("base", &base)]);
    assert_eq!(missing.why, Why::TooLong(200));

    let nothing = filled.input(None, &[], |_| "Fix it".into()).unwrap_err();
    assert_eq!(nothing.why, Why::NoProject);
    let project = ProjectId("project-1".into());
    let no_agent = filled.input(Some(&project), &[], |_| "Fix it".into());
    let no_agent = no_agent.unwrap_err();
    assert_eq!((&*no_agent.input, no_agent.why), ("fixer", Why::NoAgent));
}

#[test]
fn a_start_sent_again_unchanged_keeps_its_key_and_a_changed_one_does_not() {
    let filled = filled("custom/release-notes");
    let mut starts = Starts::default();
    let mut start = |brief: &str| {
        let input = input(&filled, &[("brief", brief)]).unwrap();
        starts.next(&filled, input)
    };
    let first = start("  Fix the cache.\nIt is stale.\n");
    assert_eq!(first.workflow, "custom/release-notes");
    assert_eq!(first.version, 3);
    assert_eq!(first.title.as_deref(), Some("Fix the cache."));
    assert_eq!(first.input["brief"], "Fix the cache.\nIt is stale.");
    assert_eq!(first.input.get("base"), None, "it was left empty");
    assert_eq!(start("Fix the cache.\nIt is stale."), first);
    assert_ne!(
        start("Fix the cache.").idempotency_key,
        first.idempotency_key
    );
}

#[test]
fn an_edited_schedule_keeps_what_it_has_and_takes_the_version_of_now() {
    let now = Timestamp::UNIX_EPOCH;
    let workflows = workflow_library(now);
    let trigger = workflows.triggers()[2].clone();
    assert_eq!((trigger.version, trigger.enabled), (2, false));
    let startable = startable(&workflows, &trigger.workflow, now).unwrap();
    let filled = Filled::of(startable, &trigger.input);
    // Its own agents, not those the definition or the project would give it.
    let opus = model("claudeAgent", "opus");
    assert_eq!(
        picked(&filled, std::slice::from_ref(&opus), Some(&opus)),
        ["gpt-5", "gpt-5"]
    );
    let listed = [ProjectId("other".into()), ProjectId(PROJECT.into())];
    assert_eq!(filled.project(listed.iter(), None), Some(&listed[1]));

    let input = input(&filled, &[("brief", "Look again.")]).unwrap();
    let save = Scheduling::of(&trigger).save(&filled, input, " ", trigger.schedule.clone());
    assert_eq!(save.trigger_id, trigger.trigger_id);
    assert_eq!(save.configuration_version, Some(3));
    assert_eq!((save.version, save.enabled), (3, false));
    assert_eq!(save.title, None, "the server names its runs");
}

#[test]
fn what_a_person_starts_each_time_takes_no_schedule() {
    let strict = WorkflowAutonomy::default();
    let triggers = WorkflowAutonomy {
        triggers_start: true,
        ..strict
    };
    let startable = filled("custom/release-notes").startable;
    let ready = startable.clone().on_schedule(strict);
    assert_eq!(ready, Ok(startable.clone()));
    let publishes = Startable {
        publishes: true,
        ..startable.clone()
    };
    let refused = publishes.clone().on_schedule(strict);
    assert_eq!(refused, Err(Unready::ManualOnly));
    assert_eq!(publishes.clone().on_schedule(triggers), Ok(publishes));
    let mut manual = startable;
    manual.template.starts = vec![WorkflowStartKind::Manual];
    assert_eq!(manual.on_schedule(triggers), Err(Unready::ManualOnly));
}
