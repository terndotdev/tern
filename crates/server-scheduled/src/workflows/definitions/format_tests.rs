//! What a definition compiles to, and what is refused before anything can run from it.

use super::*;
use crate::workflows::StepKind;
use crate::workflows::definitions::{EXAMPLE, PUBLISHING, SPLIT};
use crate::workflows::plan::InputKind;

fn example() -> Value {
    serde_json::from_str(EXAMPLE).unwrap()
}

/// One agent splits the work, one makes each part and another merges them.
fn split() -> Value {
    serde_json::from_str(SPLIT).unwrap()
}

fn step<'a>(content: &'a mut Value, id: &str) -> &'a mut Value {
    let mut steps = content["steps"].as_array_mut().unwrap().iter_mut();
    steps.find(|step| step["id"] == id).unwrap()
}

/// Why the example is refused once `change` was made to it.
fn refused(change: impl FnOnce(&mut Value)) -> String {
    let mut content = example();
    change(&mut content);
    read(content).unwrap_err()
}

/// What the step reads as its input `name`.
fn reads<'a>(plan: &'a Plan, step: &str, name: &str) -> Option<&'a Source> {
    let mut inputs = plan.step(step).unwrap().inputs.iter();
    inputs
        .find(|input| input.name == name)
        .map(|input| &input.from)
}

#[test]
fn a_definition_compiles_to_the_plan_its_steps_say() {
    let definition = read(example()).unwrap();
    assert_eq!(definition.starts, [Start::Manual, Start::Schedule]);
    let kinds: Vec<_> = definition.parameters.iter().map(|has| has.kind).collect();
    assert_eq!(
        kinds,
        [
            ParameterKind::Project,
            ParameterKind::Text { limit: 8000 },
            ParameterKind::Text { limit: 200 },
            ParameterKind::Model,
            ParameterKind::ProjectModel,
        ]
    );
    let plan = &definition.plan;
    assert!(!plan.publishes());
    let fix = plan.step("fix").unwrap();
    assert_eq!(
        (fix.kind, fix.worktree.as_deref()),
        (StepKind::Agent, Some("fix"))
    );
    let mode = fix.inputs.iter().find(|input| input.name == "runtimeMode");
    assert_eq!(
        mode.unwrap().from,
        Source::Value(json!("auto-accept-edits"))
    );
    // What the run is given comes after the prompt, which is as it was written.
    let brief = fix.inputs.iter().find(|input| input.name == "quoted:brief");
    assert_eq!(brief.unwrap().from, Source::input("/brief"));
    let summary = plan.step("summary").unwrap();
    assert_eq!(summary.operation, builtin::SUMMARIZE);
    assert_eq!(summary.after, ["fix", "changes", "review"]);
    assert_eq!(
        summary.next.target(&json!({ "result": "to-fix" })),
        &Target::step("again")
    );
    assert_eq!(
        summary.next.target(&json!({ "result": "clean" })),
        &Target::step("decide")
    );
    let decide = plan.step("decide").unwrap();
    let take = decide.ask.as_ref().unwrap().choice("take").unwrap();
    assert_eq!(take.approves, Some(Source::output("changes", "/revision")));
    // A question nobody answers never takes a path a choice takes.
    let Target::End(end) = decide.next.target(&json!({ "outcome": "withdrawn" })) else {
        panic!("the run goes on without an answer");
    };
    assert_eq!(
        (end.ending, end.detail.as_deref()),
        (Ending::Stopped, Some(UNANSWERED))
    );
}

/// The example whose first agent returns how it went, and which files it left for later.
fn returning() -> Value {
    let mut content = example();
    step(&mut content, "fix")["agent"]["returns"] = json!({
        "type": "object",
        "properties": {
            "verification": { "type": "string", "enum": ["passed", "failed", "not run"] },
            "left": { "type": "array", "items": { "type": "string" } },
            "note": { "type": "string" },
        },
        "required": ["verification", "left"],
    });
    content
}

#[test]
fn steps_read_and_go_on_by_what_an_agent_returns() {
    let mut content = returning();
    step(&mut content, "review")["agent"]["quotes"] = json!([
        { "tag": "went", "from": { "step": "fix", "field": "returns.verification" } },
        { "tag": "left", "from": { "step": "fix", "field": "returns.left" } },
        { "tag": "all", "from": { "step": "fix", "field": "returns" } },
    ]);
    step(&mut content, "fix")["next"] = json!({
        "on": "returns.verification",
        "cases": [{ "is": "failed", "next": { "end": "stopped" } }],
        "otherwise": "changes",
    });
    let definition = read(content.clone()).unwrap();
    let plan = &definition.plan;
    let schema = step(&mut content, "fix")["agent"]["returns"].clone();
    assert_eq!(reads(plan, "fix", "returns"), Some(&Source::Value(schema)));
    let next = &plan.step("fix").unwrap().next;
    let returned = |went: &str| json!({ "answer": "", "returns": { "verification": went } });
    assert_eq!(next.target(&returned("passed")), &Target::step("changes"));
    assert!(matches!(next.target(&returned("failed")), Target::End(_)));
    // A text is quoted as it is, and the rest as the data it is.
    for (name, pointer) in [
        ("quoted:went", "/returns/verification"),
        ("quoted-data:left", "/returns/left"),
        ("quoted-data:all", "/returns"),
    ] {
        let source = Source::output("fix", pointer);
        assert_eq!(reads(plan, "review", name), Some(&source), "{name}");
    }
}

#[test]
fn what_an_agent_may_not_return_is_not_read() {
    type Change = fn(&mut Value);
    for (says, field) in [
        ("\"note\" can be left out", "returns.note"),
        ("there is no \"notes\"", "returns.notes"),
        ("it has answer, model, returns", "returned"),
    ] {
        let mut content = returning();
        step(&mut content, "review")["agent"]["quotes"][0]["from"] =
            json!({ "step": "fix", "field": field });
        let why = read(content).unwrap_err();
        assert!(why.contains(says), "{says}: {why}");
    }
    let cases: &[(&str, Change)] = &[
        ("which it never is", |content| {
            step(content, "fix")["next"] = json!({
                "on": "returns.verification",
                "cases": [{ "is": "done", "next": "changes" }], "otherwise": "changes",
            });
        }),
        ("no text it always has", |content| {
            step(content, "fix")["next"] =
                json!({ "on": "returns.left", "cases": [], "otherwise": "changes" });
        }),
        ("cannot return that: returns has \"$ref\"", |content| {
            step(content, "fix")["agent"]["returns"] = json!({ "type": "object", "$ref": "a" });
        }),
        ("two things in the tag brief", |content| {
            step(content, "review")["agent"]["quotes"][1]["tag"] = json!("brief");
        }),
    ];
    for (says, change) in cases {
        let mut content = returning();
        change(&mut content);
        let why = read(content).unwrap_err();
        assert!(why.contains(says), "{says}: {why}");
    }
}

#[test]
fn a_summary_reads_what_the_agents_return_in_place_of_their_last_lines() {
    let with = |verdicts: Value| {
        let mut content = example();
        step(&mut content, "review")["agent"]["returns"] = json!({
            "type": "object", "required": ["review"],
            "properties": { "review": { "type": "string", "enum": verdicts } },
        });
        read(content)
    };
    with(json!(["clean", "findings"])).unwrap();
    let why = with(json!(["clean", "bad"])).unwrap_err();
    assert!(why.contains("nothing but clean, findings"), "{why}");
}

#[test]
fn a_step_works_through_a_list_an_agent_returns() {
    let mut content = split();
    step(&mut content, "worker")["agent"]["returns"] = json!({
        "type": "object", "properties": { "done": { "type": "boolean" } }, "required": ["done"],
    });
    let quotes = &mut step(&mut content, "worker")["agent"]["quotes"];
    let quotes = quotes.as_array_mut().unwrap();
    quotes.push(json!({ "tag": "part", "from": { "item": true } }));
    let quotes = &mut step(&mut content, "merge")["agent"]["quotes"];
    let quotes = quotes.as_array_mut().unwrap();
    quotes.push(json!({ "tag": "went", "from": { "step": "worker", "field": "returns" } }));
    let definition = read(content).unwrap();
    let plan = &definition.plan;

    let worker = plan.step("worker").unwrap();
    let each = worker.each.as_ref().unwrap();
    assert_eq!(
        (each.step.as_str(), each.pointer.as_str()),
        ("split", "/returns/tasks")
    );
    assert_eq!((each.most, each.at_once), (6, Some(3)));
    assert!(each.own_worktrees);
    assert_eq!(worker.worktree, None);
    // Whoever comes after reads all of them at once.
    for (of, name, source) in [
        ("worker", "baseRef", Source::input("/base")),
        ("worker", "quoted:title", Source::Item("/title".to_owned())),
        ("worker", "quoted-data:part", Source::Item(String::new())),
        ("merge", "quoted:reports", Source::output("worker", "")),
        (
            "merge",
            "quoted-data:went",
            Source::output("worker", "/returns"),
        ),
        (
            "changes",
            "worktrees",
            Source::output("worker", "/worktrees"),
        ),
    ] {
        assert_eq!(reads(plan, of, name), Some(&source), "{name}");
    }
}

#[test]
fn a_list_that_agents_could_not_work_through_is_refused() {
    type Change = fn(&mut Value);
    let cases: &[(&str, Change)] = &[
        ("\"max\", which goes with \"forEach\"", |content| {
            step(content, "merge")["max"] = json!(2);
        }),
        ("\"forEach\", which goes with \"agent\"", |content| {
            step(content, "changes")["forEach"] = json!({ "step": "split" });
        }),
        ("a max out of 1 to 20", |content| {
            step(content, "worker")["max"] = json!(0);
        }),
        ("a list an earlier agent returns", |content| {
            step(content, "worker")["forEach"] = json!({ "input": "brief" });
        }),
        ("a list an earlier agent returns", |content| {
            step(content, "worker")["forEach"]["optional"] = json!(true);
        }),
        ("in no \"returns\"", |content| {
            step(content, "worker")["forEach"]["field"] = json!("answer");
        }),
        ("there is no \"parts\"", |content| {
            step(content, "worker")["forEach"]["field"] = json!("returns.parts");
        }),
        ("which is text and not a list", |content| {
            step(content, "worker")["forEach"]["field"] = json!("returns.verdict");
        }),
        // Whoever approves it could not tell how many agents it starts.
        ("a maxItems of 1 to 20", |content| {
            let tasks = &mut step(content, "split")["agent"]["returns"]["properties"]["tasks"];
            tasks.as_object_mut().unwrap().shift_remove("maxItems");
        }),
        ("a maxItems of 1 to 20", |content| {
            let tasks = &mut step(content, "split")["agent"]["returns"]["properties"]["tasks"];
            tasks["maxItems"] = json!(21);
        }),
        ("side by side in the worktree shared", |content| {
            step(content, "worker")["agent"]["worktree"] = json!("shared");
        }),
        ("go on in the thread of one", |content| {
            step(content, "worker")["agent"]["continues"] = json!("split");
        }),
        ("which item is theirs", |content| {
            step(content, "worker")["agent"]["quotes"] = json!([]);
        }),
        ("there is no \"size\"", |content| {
            step(content, "worker")["agent"]["quotes"][0]["from"]["field"] = json!("size");
        }),
        ("no \"forEach\" with a list", |content| {
            step(content, "merge")["agent"]["quotes"][0]["from"] = json!({ "item": true });
        }),
        ("the one step that waits", |content| {
            step(content, "worker")["next"] = json!({ "end": "completed" });
        }),
        ("named worker-1", |content| {
            step(content, "merge")["agent"]["worktree"] = json!("worker-1");
        }),
        // Each of them has a branch and an answer of its own.
        ("it has patch, files, added, deleted", |content| {
            step(content, "merge")["agent"]["quotes"][2]["from"]["field"] = json!("branch");
        }),
        (
            "the field \"answer\" of step worker: it has none",
            |content| {
                step(content, "merge")["agent"]["quotes"][1]["from"]["field"] = json!("answer");
            },
        ),
        ("Have an agent merge them", |content| {
            step(content, "decide")["ask"]["choices"][0]["approves"] = json!("changes");
        }),
    ];
    for (says, change) in cases {
        let mut content = split();
        change(&mut content);
        let why = read(content).unwrap_err();
        assert!(why.contains(says), "{says}: {why}");
    }
}

#[test]
fn a_run_reads_only_the_inputs_it_was_given() {
    let definition = read(example()).unwrap();
    let plan = |input: &Value| given(&definition.plan, &definition.parameters, input);
    let model = json!({ "instanceId": "codex", "model": "m" });
    let mut input = json!({ "project": "p", "brief": "b", "fixer": model, "reviewer": model });
    let has_base = |plan: &Plan| {
        let mut inputs = plan.step("fix").unwrap().inputs.iter();
        inputs.any(|input| input.name == "baseRef" && input.kind == InputKind::Text)
    };
    let without = plan(&input).unwrap();
    assert!(!has_base(&without));
    without.validate().unwrap();
    input["base"] = json!("main");
    assert!(has_base(&plan(&input).unwrap()));
    input["brief"] = Value::Null;
    assert!(plan(&input).unwrap_err().contains("brief"));
}

#[test]
fn branches_run_side_by_side_and_join() {
    let ask = |id: &str, role: &str, next: &str| {
        json!({ "id": id, "next": next,
                "agent": { "role": role, "access": "approval-required", "prompt": "Answer." } })
    };
    let mut compare = ask("compare", "one", "");
    compare["agent"]["quotes"] = json!([
        { "tag": "first", "from": { "step": "first" } },
        { "tag": "second", "from": { "step": "second", "field": "answer" } },
    ]);
    compare["next"] = json!({ "end": "completed", "result": { "step": "compare" } });
    let content = json!({
        "format": 1, "name": "ask-two",
        "inputs": [{ "name": "in", "type": "project" }],
        "roles": [{ "name": "one" }, { "name": "two" }],
        "start": { "branches": ["first", "second"], "join": "compare" },
        "steps": [ask("first", "one", "compare"), ask("second", "two", "compare"), compare],
    });
    let definition = read(content).unwrap();
    assert_eq!(definition.starts, [Start::Manual]);
    assert_eq!(
        definition.plan.start,
        Target::fork(&["first", "second"], "compare")
    );
}

#[test]
fn github_starts_a_definition_that_names_the_input_its_text_goes_in() {
    let on = |starts: Value| {
        let mut content = example();
        content["on"] = starts;
        read(content)
    };
    let both = json!([{ "type": "manual" }, { "type": "github", "input": "brief" }]);
    let definition = on(both).unwrap();
    assert_eq!(definition.starts, [Start::Manual, Start::Github]);
    assert_eq!(definition.github.as_deref(), Some("brief"));
    for (start, why) in [
        (json!({ "type": "github" }), "needs an \"input\""),
        (
            json!({ "type": "manual", "input": "brief" }),
            "no other has one",
        ),
        (
            json!({ "type": "github", "input": "project" }),
            "no input of type text",
        ),
        (
            json!({ "type": "github", "input": "nothing" }),
            "no input of type text",
        ),
    ] {
        let refused = on(json!([start])).unwrap_err();
        assert!(refused.contains(why), "{refused}");
    }
}

#[test]
fn the_hash_is_of_what_a_definition_says_and_not_of_how_it_is_laid_out() {
    let text = EXAMPLE.replace("  ", "\t");
    let mut other: Value = serde_json::from_str(&text).unwrap();
    let first = other.as_object_mut().unwrap().shift_remove("format");
    other["format"] = first.unwrap();
    let definition = read(example()).unwrap();
    assert_eq!(read(other.clone()).unwrap().hash, definition.hash);
    step(&mut other, "fix")["agent"]["prompt"] = json!("Fix it, and push.");
    assert_ne!(read(other).unwrap().hash, definition.hash);
}

#[test]
fn nothing_in_a_definition_runs_a_command_or_a_script() {
    for does in ["shell", "exec", "run", "node", "read-implementations", ""] {
        let why = refused(|content| {
            let changes = step(content, "changes");
            changes["do"] = json!(does);
            changes["with"] = json!({ "command": "true" });
        });
        assert!(why.contains("no command and no script"), "{does}: {why}");
    }
    for (field, value) in [
        ("run", json!("echo hi")),
        ("script", json!("index.ts")),
        ("env", json!({ "A": "b" })),
    ] {
        let why = refused(|content| step(content, "changes")[field] = value.clone());
        assert!(why.contains(&format!("unknown field `{field}`")), "{why}");
        let why = refused(|content| step(content, "fix")["agent"][field] = value.clone());
        assert!(why.contains(&format!("unknown field `{field}`")), "{why}");
        let why = refused(|content| content[field] = value);
        assert!(why.contains(&format!("unknown field `{field}`")), "{why}");
    }
}

#[test]
fn a_definition_no_run_could_follow_is_refused_with_what_is_wrong() {
    type Change = fn(&mut Value);
    let cases: &[(&str, Change)] = &[
        ("Update tern", |content| content["format"] = json!(2)),
        ("needs \"format\"", |content| *content = json!([])),
        ("cannot name it", |content| {
            content["name"] = json!("../fix")
        }),
        ("cannot name it", |content| content["name"] = json!("con")),
        ("go round in a cycle", |content| {
            step(content, "final-changes")["next"] = json!("review");
        }),
        ("names step nowhere", |content| {
            step(content, "fix")["next"] = json!("nowhere");
        }),
        ("no path from the start", |content| {
            step(content, "again")["next"] = json!("decide-again");
        }),
        ("two steps have the id", |content| {
            step(content, "again")["id"] = json!("fix");
        }),
        ("role \"tester\"", |content| {
            step(content, "fix")["agent"]["role"] = json!("tester");
        }),
        // An input is no agent.
        ("role \"brief\"", |content| {
            step(content, "fix")["agent"]["role"] = json!("brief");
        }),
        ("named fixer", |content| {
            content["roles"][1]["name"] = json!("fixer");
        }),
        ("the agent of the role fixer", |content| {
            content["roles"][0]["agent"] = json!({ "model": "gpt-5.4" });
        }),
        ("the access \"yolo\"", |content| {
            step(content, "fix")["agent"]["access"] = json!("yolo");
        }),
        ("input of type project", |content| {
            content["inputs"][0] = json!({ "name": "project", "type": "text" });
        }),
        ("the field \"diff\"", |content| {
            step(content, "review")["agent"]["quotes"][1]["from"]["field"] = json!("diff");
        }),
        ("no input of type text", |content| {
            step(content, "review")["agent"]["quotes"][0]["from"]["input"] = json!("fixer");
        }),
        // Only the path with a second round runs it.
        ("without step again", |content| {
            step(content, "decide")["ask"]["references"] = json!(["again"]);
        }),
        ("not always text", |content| {
            step(content, "decide")["ask"]["text"] = json!({ "step": "fix" });
        }),
        ("exactly one of", |content| {
            step(content, "fix")["do"] = json!("worktree-changes");
        }),
        ("a worktree", |content| {
            step(content, "changes")["with"]["step"] = json!("decide");
        }),
        ("names its worktree", |content| {
            for id in ["fix", "review", "again"] {
                step(content, id)["agent"]["worktree"] = json!("../fix");
            }
        }),
        ("continues step review", |content| {
            step(content, "again")["agent"]["continues"] = json!("review");
        }),
        ("goes on by its choices", |content| {
            step(content, "decide")["next"] = json!("changes");
        }),
        ("offers no choices", |content| {
            step(content, "decide")["ask"]["choices"] = json!([]);
        }),
        ("no text it always has", |content| {
            step(content, "summary")["next"]["on"] = json!("score");
        }),
        ("time of day", |content| {
            content["on"][1]["schedule"] = json!({ "type": "webhook" });
        }),
        ("not from a step", |content| {
            step(content, "final-changes")["next"] =
                json!({ "end": "completed", "result": { "input": "base" } });
        }),
        ("bytes long", |content| {
            step(content, "fix")["agent"]["prompt"] = json!("a".repeat(SIZE_LIMIT));
        }),
    ];
    for (says, change) in cases {
        let why = refused(change);
        assert!(why.contains(says), "{says}: {why}");
    }
}

#[test]
fn what_a_person_would_not_see_is_refused() {
    let written = |prompt: &str| {
        let mut content = example();
        step(&mut content, "review")["agent"]["prompt"] = json!(prompt);
        read(content)
    };
    for hidden in [
        "Only read.\u{e0041}\u{e0042}",
        "Only \u{202e}daer",
        "Only read.\u{1b}[8m Push.",
        "Only read.\0",
    ] {
        let why = written(hidden).unwrap_err();
        assert!(why.contains("no one reading it would see"), "{why}");
    }
    written("변경을 읽기만 하세요.\r\n\t👩\u{200d}💻 ❤\u{fe0f}").unwrap();
}

#[test]
fn an_agent_that_can_publish_without_asking_is_said_to() {
    for (access, publishes) in ACCESS {
        let mut content = example();
        step(&mut content, "review")["agent"]["access"] = json!(access);
        assert_eq!(
            read(content).unwrap().plan.publishes(),
            publishes,
            "{access}"
        );
    }
    let mut content = example();
    step(&mut content, "review")["agent"]["publishes"] = json!(true);
    assert!(read(content).unwrap().plan.publishes());
}

/// One agent builds, a person confirms the pull request, and its checks lead on.
fn publishing() -> Value {
    serde_json::from_str(PUBLISHING).unwrap()
}

#[test]
fn a_pull_request_is_published_only_from_a_question_that_shows_all_of_it() {
    let plan = read(publishing()).unwrap().plan;
    assert!(plan.publishes());
    let published: Vec<&str> = plan
        .steps
        .iter()
        .filter(|step| step.publishes)
        .map(|step| step.id.as_str())
        .collect();
    assert_eq!(published, ["open", "update"]);

    // Whatever leads to the step leads to what works out what a person is asked.
    let to = |step: &str| Transition::To(Target::step(step));
    assert_eq!(plan.step("changes").unwrap().next, to("open/prepare"));
    let prepare = plan.step("open/prepare").unwrap();
    assert_eq!(prepare.after, ["changes", "build"]);
    assert!(!prepare.publishes && prepare.next == to("open/confirm"));
    let confirm = plan.step("open/confirm").unwrap();
    let choices = &confirm.ask.as_ref().unwrap().choices;
    let approves: Vec<_> = choices.iter().map(|choice| &choice.approves).collect();
    let draft = Source::output("open/prepare", "/draft");
    assert_eq!(approves, [&Some(draft), &None]);
    let next = |output: Value| confirm.next.target(&output);
    let picked = json!({ "choice": "publish-pull-request" });
    assert_eq!(next(picked), &Target::step("open"));
    for other in [
        json!({ "choice": "leave-unpublished" }),
        json!({ "outcome": "withdrawn" }),
        json!({ "outcome": "expired" }),
    ] {
        let Target::End(end) = next(other) else {
            panic!("the run goes on unconfirmed");
        };
        assert_eq!(end.detail.as_deref(), Some("You left the pull request."));
    }
    let confirmed = Some(&Source::output("open/confirm", ""));
    assert_eq!(reads(&plan, "open", "confirmed"), confirmed);

    // It opens a draft when it says so, and a definition from before that keeps its plan.
    assert_eq!(reads(&plan, "open/prepare", "draft"), None);
    let mut content = publishing();
    step(&mut content, "open")["with"]["draft"] = json!(true);
    let plan = read(content).unwrap().plan;
    let draft = Some(&Source::Value(json!(true)));
    assert_eq!(reads(&plan, "open/prepare", "draft"), draft);

    // Not even a question of the definition's own, whose choice approves the changes, goes past it.
    let mut content = publishing();
    step(&mut content, "changes")["next"] = json!("decide");
    let decide = json!({ "id": "decide", "ask": { "title": "Publish?", "choices": [
        { "value": "yes", "approves": "changes", "next": "open" },
    ] } });
    content["steps"].as_array_mut().unwrap().push(decide);
    let plan = read(content).unwrap().plan;
    let asked = &plan.step("decide").unwrap().next;
    let yes = asked.target(&json!({ "choice": "yes" }));
    assert_eq!(yes, &Target::step("open/prepare"));
}

#[test]
fn the_app_has_words_for_the_choices_and_for_a_run_that_publishes_nothing() {
    let known = include_str!("../../../../scheduled/src/workflows/names/confirm.json");
    let known: Value = serde_json::from_str(known).unwrap();
    let mut content = publishing();
    let open = step(&mut content, "open").as_object_mut().unwrap();
    open.remove("unconfirmed");
    let plan = read(content).unwrap().plan;
    let confirm = plan.step("open/confirm").unwrap();
    let choices = &confirm.ask.as_ref().unwrap().choices;
    let said = choices
        .iter()
        .map(|choice| (choice.value.clone(), json!(choice.description)));
    assert_eq!(Value::Object(said.collect()), known["choices"]);
    let left = confirm
        .next
        .target(&json!({ "choice": "leave-unpublished" }));
    let Target::End(end) = left else {
        panic!("the run goes on");
    };
    assert_eq!(json!(end.detail), known["ending"]);
}

#[test]
fn a_start_that_gives_no_base_leaves_it_to_the_worktree() {
    let definition = read(publishing()).unwrap();
    let has_base = |input: Value| {
        let plan = given(&definition.plan, &definition.parameters, &input).unwrap();
        reads(&plan, "open/prepare", "base").is_some()
    };
    let mut input = json!({ "project": "p", "brief": "b", "builder": {} });
    assert!(!has_base(input.clone()));
    input["base"] = json!("next");
    assert!(has_base(input));
}

#[test]
fn a_pull_request_that_nobody_could_be_asked_about_is_refused() {
    for (id, field, value, says) in [
        (
            "changes",
            "unconfirmed",
            json!("open"),
            "goes with \"do\": \"pull-request.create\"",
        ),
        (
            "open",
            "with",
            json!({ "changes": "build", "title": "T" }),
            "worktree-changes",
        ),
        (
            "open",
            "with",
            json!({ "changes": "changes", "title": " " }),
            "no title",
        ),
        (
            "open",
            "with",
            json!({ "changes": "changes", "title": "T", "ask": false }),
            "unknown field `ask`",
        ),
        (
            "open",
            "publishes",
            json!(false),
            "unknown field `publishes`",
        ),
    ] {
        let mut content = publishing();
        step(&mut content, id)[field] = value;
        let why = read(content).unwrap_err();
        assert!(why.contains(says), "{says}: {why}");
    }
}

#[test]
fn a_step_waits_for_a_pull_request_the_run_published_and_goes_on_by_what_came() {
    let plan = read(publishing()).unwrap().plan;
    for (id, operation, minutes) in [
        ("checks", builtin::CHECKS, 240),
        ("review", builtin::REVIEW, WAIT_MINUTES),
    ] {
        let wait = plan.step(id).unwrap();
        assert_eq!((wait.kind, &*wait.operation), (StepKind::Wait, operation));
        assert!(!wait.publishes);
        let within = Some(&Source::Value(json!(minutes)));
        assert_eq!(reads(&plan, id, "minutes"), within);
    }
    let checks = &plan.step("checks").unwrap().next;
    let failed = checks.target(&json!({ "result": "failed" }));
    assert_eq!(failed, &Target::step("fix"));

    for (id, field, value, says) in [
        (
            "checks",
            "with",
            json!({ "pullRequest": "changes" }),
            "does not do pull-request.create",
        ),
        (
            "checks",
            "with",
            json!({ "pullRequest": "open", "timeoutMinutes": 0 }),
            "out of 1 to",
        ),
        // The run did not publish it on that path.
        ("open", "unconfirmed", json!("checks"), "without step open"),
    ] {
        let mut content = publishing();
        step(&mut content, id)[field] = value;
        let why = read(content).unwrap_err();
        assert!(why.contains(says), "{says}: {why}");
    }
}
