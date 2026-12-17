//! Ported from upstream's `AntigravityChildWork.test.ts`: which children a subagent call
//! launched, and what their transcripts read as.

use std::fs;
use std::os::unix::fs::symlink;
use std::path::Path;

use serde_json::json;
use tern_server_acp_core::flavor::Sibling;
use url::Url;

use super::native_kit::{
    CHILD, ROOT, Steps, auto_approved, invoke_step, jsonl, launch, launch_of, make_profile,
    planner_step, transcript_lines, write_brain, write_file, write_swarm_worker, write_transcript,
};
use crate::antigravity::native::AppDataDir;
use crate::antigravity::native::child_work::{NativeChildWork, read_child_work};
use crate::antigravity::native::launches::{
    ANTIGRAVITY_SUBAGENT_BATCH_TITLE, BatchLaunch, antigravity_subagent_launches,
    describe_antigravity_subagent_launches,
};
use crate::antigravity::native::paths::{EntryKind, managed_path, profile_root};
use crate::antigravity::sanitize_antigravity_tool_payload;

/// Steps written for the transcript's `file:` URL.
type StepsOf<'a> = Box<dyn Fn(&str) -> Steps + 'a>;

const OPAQUE: &str = "35bea692fa95447fbdae6333fec5515f";

fn batch(title: Option<&str>, prompt: &str) -> BatchLaunch {
    BatchLaunch {
        title: title.map(str::to_owned),
        prompt: prompt.to_owned(),
    }
}

fn sibling(native_task_id: &str, launch: &BatchLaunch) -> Sibling {
    Sibling {
        native_task_id: native_task_id.to_owned(),
        title: launch.title.clone(),
        prompt: launch.prompt.clone(),
    }
}

fn read_in(
    app_data: AppDataDir,
    profile: &Path,
    native_task_id: &str,
    launch: Option<&BatchLaunch>,
    siblings: &[Sibling],
) -> Vec<NativeChildWork> {
    let fallback = batch(None, "Readme check");
    read_child_work(
        profile,
        app_data,
        ROOT,
        native_task_id,
        launch.unwrap_or(&fallback),
        siblings,
    )
    .expect("a read")
}

fn read(
    profile: &Path,
    native_task_id: &str,
    launch: Option<&BatchLaunch>,
    siblings: &[Sibling],
) -> Vec<NativeChildWork> {
    read_in(
        AppDataDir::Managed,
        profile,
        native_task_id,
        launch,
        siblings,
    )
}

/// Each step's text, or its first tool call's name.
fn step_texts(child: &NativeChildWork) -> Vec<String> {
    child
        .steps
        .as_ref()
        .expect("steps")
        .iter()
        .map(|step| {
            step.text
                .clone()
                .unwrap_or_else(|| step.tool_calls[0].name.clone())
        })
        .collect()
}

fn roles(children: &[NativeChildWork]) -> Vec<&str> {
    children.iter().map(|child| child.role.as_str()).collect()
}

#[test]
fn an_omitted_log_uri_uses_the_proven_childs_profile_transcript() {
    let profile = make_profile(AppDataDir::Managed, |_| auto_approved(""), None);
    let children = read(profile.path(), &format!("{ROOT}:1"), None, &[]);
    assert_eq!(children.len(), 1);
    assert_eq!(
        step_texts(&children[0]).last().unwrap(),
        "marker 4242 found"
    );

    let profile = make_profile(AppDataDir::Managed, |_| auto_approved("invalid-uri"), None);
    let children = read(profile.path(), &format!("{ROOT}:1"), None, &[]);
    assert_eq!(children.len(), 1);
    assert!(children[0].steps.is_none());
}

#[test]
fn follows_an_auto_approved_call_id_through_its_planner_step_to_the_record() {
    // agy keeps its app data in `antigravity-acp` when tern starts it and in `antigravity-cli`
    // when the user's own agy runs; both read the same way.
    for app_data in [AppDataDir::Managed, AppDataDir::Local] {
        let profile = make_profile(app_data, auto_approved, None);
        let children = read_in(app_data, profile.path(), &format!("{ROOT}:1"), None, &[]);
        let [child] = children.as_slice() else {
            panic!("one child, got {children:?}");
        };
        assert_eq!(child.conversation_id, CHILD);
        assert_eq!(child.role, launch().role);
        assert_eq!(child.prompt, launch().prompt);
        assert!(!child.truncated);
        // The launch envelope repeats the prompt shown above, so the steps start with the child's work.
        assert_eq!(
            step_texts(child),
            [
                "view_file",
                "2: child read marker 4242",
                "marker 4242 found"
            ]
        );
        assert_eq!(
            child.steps.as_ref().unwrap()[0].tool_calls[0].input,
            r#"{"AbsolutePath":"/project/README.md"}"#
        );
    }
    // Each reads only its own folder.
    let managed = make_profile(AppDataDir::Managed, auto_approved, None);
    assert!(
        read_in(
            AppDataDir::Local,
            managed.path(),
            &format!("{ROOT}:1"),
            None,
            &[]
        )
        .is_empty()
    );
}

#[test]
fn needs_proof_that_the_call_id_belongs_to_the_parents_record() {
    let profile = make_profile(
        AppDataDir::Managed,
        |log_uri| {
            let mut steps = auto_approved(log_uri);
            steps.push((5, 15, planner_step(&["call-b", "call-c"])));
            steps.push((
                6,
                127,
                invoke_step("call-b", &[launch()], &[(CHILD, log_uri)]),
            ));
            steps.push((
                7,
                127,
                invoke_step("call-c", &[launch()], &[(CHILD, log_uri)]),
            ));
            steps
        },
        None,
    );
    // Another session's id, a step that is not the planner call, and parallel calls that share one id.
    assert!(
        read(
            profile.path(),
            "00000000-0000-4000-8000-000000000000:1",
            None,
            &[]
        )
        .is_empty()
    );
    assert!(read(profile.path(), &format!("{ROOT}:2"), None, &[]).is_empty());
    assert!(read(profile.path(), &format!("{ROOT}:5"), None, &[]).is_empty());
}

#[test]
fn matches_a_permission_prompt_call_by_its_launch_text_only_when_unique() {
    let other = launch_of("Test Runner", "Run the tests");
    let long = launch_of(
        "Long Reader",
        &format!("Read this:\n🚀{}", "x".repeat(7_999)),
    );
    // A role's leading byte order mark is part of its text.
    let marked = launch_of("\u{FEFF}Marked", "Check the mark");
    let profile = make_profile(
        AppDataDir::Managed,
        |log_uri| {
            let children = [(CHILD, log_uri)];
            vec![
                (2, 127, invoke_step("x", &[launch()], &children)),
                (
                    8,
                    127,
                    invoke_step("w", std::slice::from_ref(&long), &children),
                ),
                (
                    10,
                    127,
                    invoke_step("v", std::slice::from_ref(&marked), &children),
                ),
                (
                    4,
                    127,
                    invoke_step("y", std::slice::from_ref(&other), &children),
                ),
                (
                    6,
                    127,
                    invoke_step("z", std::slice::from_ref(&other), &children),
                ),
            ]
        },
        None,
    );
    let described = describe_antigravity_subagent_launches(&[launch()]);
    let matched = read(profile.path(), OPAQUE, Some(&described), &[]);
    assert_eq!(roles(&matched), [launch().role]);
    // tern knows a second batch with this text that the agent has not recorded yet.
    let twin = sibling("f00d", &described);
    assert!(read(profile.path(), OPAQUE, Some(&described), &[twin]).is_empty());
    // tern stores the launch from the bounded tool payload, which keeps only a long prompt's tail.
    let payload = sanitize_antigravity_tool_payload(
        &json!({ "Subagents": [{ "Role": long.role, "Prompt": long.prompt }] }),
    );
    let stored = antigravity_subagent_launches(payload.as_ref()).expect("launches");
    let stored = describe_antigravity_subagent_launches(&stored);
    let long_match = read(profile.path(), OPAQUE, Some(&stored), &[]);
    assert_eq!(long_match.len(), 1);
    assert_eq!(long_match[0].prompt, long.prompt);
    // The cut splits the rocket's surrogate pair. JavaScript keeps the lone low surrogate; a Rust
    // string holds U+FFFD in its place, on both sides of the comparison.
    let saved = batch(
        Some(&long.role),
        &format!(
            "[Earlier output truncated]\n\n\u{FFFD}{}",
            "x".repeat(7_999)
        ),
    );
    let saved_match = read(profile.path(), OPAQUE, Some(&saved), &[]);
    assert_eq!(saved_match.len(), 1);
    assert_eq!(saved_match[0].prompt, long.prompt);
    let marked_launch = describe_antigravity_subagent_launches(std::slice::from_ref(&marked));
    assert_eq!(
        read(profile.path(), OPAQUE, Some(&marked_launch), &[]).len(),
        1
    );
    let unmarked = batch(Some("Marked"), &marked.prompt);
    assert!(read(profile.path(), OPAQUE, Some(&unmarked), &[]).is_empty());
    let other_launch = describe_antigravity_subagent_launches(std::slice::from_ref(&other));
    assert!(read(profile.path(), OPAQUE, Some(&other_launch), &[]).is_empty());
    assert!(
        read(
            profile.path(),
            OPAQUE,
            Some(&batch(None, "Readme check")),
            &[]
        )
        .is_empty()
    );
}

#[test]
fn leaves_an_auto_approved_batchs_record_out_of_a_launch_text_match() {
    let profile = make_profile(AppDataDir::Managed, auto_approved, None);
    let described = describe_antigravity_subagent_launches(&[launch()]);
    assert_eq!(read(profile.path(), OPAQUE, Some(&described), &[]).len(), 1);
    // An earlier auto-approved batch stored no launch text, but its planner step claims the record.
    let auto = Sibling {
        native_task_id: format!("{ROOT}:1"),
        title: Some(ANTIGRAVITY_SUBAGENT_BATCH_TITLE.to_owned()),
        prompt: String::new(),
    };
    assert!(
        read(
            profile.path(),
            OPAQUE,
            Some(&described),
            std::slice::from_ref(&auto)
        )
        .is_empty()
    );
    // A sibling that cannot be ruled out refuses the match: its planner step is unreadable, or it
    // is a permission batch whose launch text is missing or cut.
    let unruled = [
        Sibling {
            native_task_id: format!("{ROOT}:99"),
            ..auto.clone()
        },
        sibling(
            "0ld",
            &batch(Some(ANTIGRAVITY_SUBAGENT_BATCH_TITLE), "Running"),
        ),
        // Its stored launch was cut, so it may be this same launch.
        sibling(
            "cut",
            &batch(Some(&launch().role), "[Earlier output truncated]\n\nmarker"),
        ),
        sibling(
            "cut",
            &batch(Some("[Earlier output truncated]\n\nReader"), "x"),
        ),
        sibling("cut", &batch(None, "[Earlier output truncated]\n\nx")),
    ];
    for unruled in unruled {
        assert!(
            read(
                profile.path(),
                OPAQUE,
                Some(&described),
                std::slice::from_ref(&unruled)
            )
            .is_empty(),
            "{unruled:?}"
        );
    }
    // A cut prompt under different roles is another launch.
    let other = sibling(
        "cut",
        &batch(Some("Test Runner"), "[Earlier output truncated]\n\nx"),
    );
    assert_eq!(
        read(profile.path(), OPAQUE, Some(&described), &[other]).len(),
        1
    );
}

#[test]
fn reads_no_transcript_outside_the_childs_own_profile_path() {
    let outside = tempfile::tempdir().expect("a folder");
    let secret = write_file(
        outside.path(),
        &["transcript.jsonl"],
        jsonl(&transcript_lines()[3..]),
    );
    let secret_uri = Url::from_file_path(&secret).unwrap().to_string();
    let named = make_profile(AppDataDir::Managed, |_| auto_approved(&secret_uri), None);
    let children = read(named.path(), &format!("{ROOT}:1"), None, &[]);
    assert_eq!(children[0].role, launch().role);
    assert_eq!(children[0].steps, None);

    let linked = make_profile(AppDataDir::Managed, auto_approved, None);
    fs::remove_file(&linked.transcript_path).unwrap();
    symlink(&secret, &linked.transcript_path).unwrap();
    assert_eq!(
        read(linked.path(), &format!("{ROOT}:1"), None, &[])[0].steps,
        None
    );
}

#[test]
fn reads_only_the_tail_of_a_large_transcript() {
    let filler = json!({
        "step_index": 0,
        "type": "VIEW_FILE",
        "status": "DONE",
        "content": "x".repeat(10_000),
    })
    .to_string();
    let last_line = format!("{}\n", transcript_lines()[3]);
    let transcript = format!("{}\n{last_line}", vec![filler.clone(); 40].join("\n"));
    let profile = make_profile(AppDataDir::Managed, auto_approved, Some(&transcript));
    let children = read(profile.path(), &format!("{ROOT}:1"), None, &[]);
    let steps = children[0].steps.as_ref().unwrap();
    assert!(children[0].truncated);
    assert!(steps.len() < 40);
    assert_eq!(
        steps.last().unwrap().text.as_deref(),
        Some("marker 4242 found")
    );
    assert!(steps[0].text.as_ref().unwrap().chars().count() <= 4_001);

    let step = json!({ "step_index": 2, "type": "VIEW_FILE", "content": "" });
    let remaining = 256 * 1024 - (step.to_string().len() + 1 + last_line.len());
    let first_line = json!({
        "step_index": 2,
        "type": "VIEW_FILE",
        "content": format!("{}{}", "é".repeat(remaining / 2), "x".repeat(remaining % 2)),
    })
    .to_string();
    let aligned = make_profile(
        AppDataDir::Managed,
        auto_approved,
        Some(&format!("{filler}\n{first_line}\n{last_line}")),
    );
    let children = read(aligned.path(), &format!("{ROOT}:1"), None, &[]);
    assert!(children[0].truncated);
    let indices: Vec<u64> = children[0]
        .steps
        .as_ref()
        .unwrap()
        .iter()
        .map(|step| step.index)
        .collect();
    assert_eq!(indices, [2, 3]);

    // `padEnd` to `first_line.length + byteLength(last_line) + 1`, all ASCII spaces.
    let padded_line = format!("{first_line}{}", " ".repeat(last_line.len() + 1));
    let undelimited = make_profile(
        AppDataDir::Managed,
        auto_approved,
        Some(&format!("{filler}{padded_line}")),
    );
    let children = read(undelimited.path(), &format!("{ROOT}:1"), None, &[]);
    assert!(children[0].truncated);
    assert_eq!(children[0].steps, Some(Vec::new()));
}

#[test]
fn refuses_links_between_children_and_sessions_inside_the_same_profile() {
    let sibling_id = "b468c0e1d2f34a5b6c7d8e9f0a1b2c3d";
    // The record names this child's literal path, but the child folder links to a sibling.
    let linked = make_profile(AppDataDir::Managed, auto_approved, None);
    let brain = linked.path().join("antigravity-acp").join("brain");
    fs::rename(brain.join(CHILD), brain.join(sibling_id)).unwrap();
    symlink(brain.join(sibling_id), brain.join(CHILD)).unwrap();
    let children = read(linked.path(), &format!("{ROOT}:1"), None, &[]);
    assert_eq!(children[0].role, launch().role);
    assert_eq!(children[0].steps, None);

    // This session's database links to another session's records.
    let other = make_profile(AppDataDir::Managed, auto_approved, None);
    let conversations = other.path().join("antigravity-acp").join("conversations");
    let peer = conversations.join("00000000-0000-4000-8000-000000000000.db");
    fs::rename(conversations.join(format!("{ROOT}.db")), &peer).unwrap();
    symlink(&peer, conversations.join(format!("{ROOT}.db"))).unwrap();
    assert!(read(other.path(), &format!("{ROOT}:1"), None, &[]).is_empty());
}

#[test]
fn proves_a_managed_path_only_below_the_canonical_profile_without_links() {
    let profile = make_profile(AppDataDir::Local, auto_approved, None);
    let root = profile_root(profile.path()).unwrap();
    let segments = [
        "antigravity-cli",
        "brain",
        CHILD,
        ".system_generated",
        "logs",
        "transcript.jsonl",
    ];
    let entry = managed_path(&root, &segments, EntryKind::File).expect("the transcript");
    assert_eq!(entry.path, root.join(segments.join("/")));
    // The wrong type, a missing entry, and a profile path that is not canonical.
    assert!(managed_path(&root, &segments, EntryKind::Directory).is_none());
    assert!(managed_path(&root, &["antigravity-acp"], EntryKind::Directory).is_none());
    assert!(
        managed_path(
            &root.join("antigravity-cli/.."),
            &segments[1..],
            EntryKind::File
        )
        .is_none()
    );
    // A linked folder anywhere on the way.
    let logs = root
        .join("antigravity-cli/brain")
        .join(CHILD)
        .join(".system_generated/logs");
    fs::rename(&logs, root.join("logs")).unwrap();
    symlink(root.join("logs"), &logs).unwrap();
    assert!(managed_path(&root, &segments, EntryKind::File).is_none());
    assert!(managed_path(&root, &segments[..5], EntryKind::Directory).is_none());
}

#[test]
fn declines_a_launch_text_match_it_cannot_prove_unique_within_its_scan_bounds() {
    let record =
        |call_id: &str, log_uri: &str| invoke_step(call_id, &[launch()], &[(CHILD, log_uri)]);
    let other = launch_of("Test Runner", "Run the tests");
    let filler = |idx: i64, log_uri: &str| {
        (
            idx,
            127,
            invoke_step(
                &format!("f{idx}"),
                std::slice::from_ref(&other),
                &[(CHILD, log_uri)],
            ),
        )
    };
    let described = describe_antigravity_subagent_launches(&[launch()]);
    let cases: [StepsOf; 3] = [
        // More records than one open may scan.
        Box::new(|log_uri| {
            let mut steps = vec![(1, 127, record("x", log_uri))];
            steps.extend((0..200).map(|index| filler(index + 2, log_uri)));
            steps
        }),
        // An oversized record could hold an identical launch.
        Box::new(|log_uri| {
            vec![
                (1, 127, record("x", log_uri)),
                (2, 127, vec![0; 1024 * 1024 + 1]),
            ]
        }),
        // So could one this reader cannot decode.
        Box::new(|log_uri| vec![(1, 127, record("x", log_uri)), (2, 127, vec![0xff, 0xff])]),
    ];
    for steps in cases {
        let profile = make_profile(AppDataDir::Managed, steps, None);
        assert!(read(profile.path(), OPAQUE, Some(&described), &[]).is_empty());
    }
}

#[test]
fn keeps_the_batch_view_for_a_batch_over_the_child_limit() {
    let profile = make_profile(
        AppDataDir::Managed,
        |log_uri| {
            vec![
                (1, 15, planner_step(&["call-a"])),
                (
                    2,
                    127,
                    invoke_step("call-a", &vec![launch(); 17], &vec![(CHILD, log_uri); 17]),
                ),
            ]
        },
        None,
    );
    assert!(read(profile.path(), &format!("{ROOT}:1"), None, &[]).is_empty());
}

#[test]
fn follows_a_detached_launch_id_through_the_childs_inbox_to_its_transcript() {
    let profile = tempfile::tempdir().unwrap();
    let profile = profile.path();
    let sibling_id = "b468c0e1-d2f3-4a5b-6c7d-8e9f0a1b2c3d";
    let launch = launch();

    // Matches real agy 1.5.12 records (no legacy step_type=127 database row).
    write_brain(
        profile,
        &[
            ROOT,
            ".system_generated",
            "subagents",
            &format!("{CHILD}.json"),
        ],
        &json!({
            "conversationId": CHILD,
            "subagentDescriptor": { "typeName": "research", "role": launch.role },
            "state": "SUBAGENT_STATE_ALIVE",
        }),
    );
    write_brain(
        profile,
        &[CHILD, ".system_generated", "messages", "launch.json"],
        &json!({
            "sender": ROOT,
            "content": launch.prompt,
            "sourceMetadata": {
                "tool": {
                    "conversationId": ROOT,
                    "stepIndex": 2,
                    "toolCall": {
                        "id": "call_11340266277043349041",
                        "name": "invoke_subagent",
                        "argumentsJson": json!({
                            "TypeName": "research",
                            "Role": launch.role,
                            "Prompt": launch.prompt,
                        }).to_string(),
                    },
                },
            },
        }),
    );
    write_brain(
        profile,
        &[CHILD, ".system_generated", "messages", "read.json"],
        &json!({ "launch": true }),
    );
    write_transcript(
        profile,
        CHILD,
        &[
            json!({
                "step_index": 0,
                "type": "SYSTEM_MESSAGE",
                "status": "DONE",
                "content": format!("<SYSTEM_MESSAGE>\n[Message] sender={ROOT} content={}\n</SYSTEM_MESSAGE>", launch.prompt),
            }),
            json!({
                "step_index": 1,
                "type": "PLANNER_RESPONSE",
                "status": "DONE",
                "tool_calls": [{ "name": "read_file", "args": { "Path": "\"/project/README.md\"" } }],
            }),
            json!({ "step_index": 2, "type": "GENERIC", "status": "DONE", "content": "2: MAGIC_TOKEN=probe-38478-ok" }),
        ],
    );

    // A second detached child without argumentsJson falls back to descriptor role and message content.
    write_brain(
        profile,
        &[
            ROOT,
            ".system_generated",
            "subagents",
            &format!("{sibling_id}.json"),
        ],
        &json!({ "conversationId": sibling_id, "subagentDescriptor": { "typeName": "research", "role": "Line Counter" } }),
    );
    write_brain(
        profile,
        &[sibling_id, ".system_generated", "messages", "launch.json"],
        &json!({
            "sender": ROOT,
            "content": "Count lines in README.md",
            "sourceMetadata": { "tool": { "toolCall": { "id": "call_22340266277043349042", "name": "invoke_subagent" } } },
        }),
    );
    // A follow-up send_message must not be treated as a launch.
    write_brain(
        profile,
        &[sibling_id, ".system_generated", "messages", "followup.json"],
        &json!({
            "sender": ROOT,
            "content": "Also check LICENSE",
            "sourceMetadata": { "tool": { "toolCall": { "id": "call_followup", "name": "send_message" } } },
        }),
    );

    let children = read(
        profile,
        "call_11340266277043349041",
        Some(&batch(Some(&launch.role), &launch.prompt)),
        &[],
    );
    let [first] = children.as_slice() else {
        panic!("one child, got {children:?}");
    };
    assert_eq!(
        (
            first.conversation_id.as_str(),
            first.role.as_str(),
            first.prompt.as_str(),
            first.truncated
        ),
        (CHILD, launch.role.as_str(), launch.prompt.as_str(), false)
    );
    assert_eq!(
        step_texts(first),
        ["read_file", "2: MAGIC_TOKEN=probe-38478-ok"]
    );
    assert_eq!(
        first.steps.as_ref().unwrap()[0].tool_calls[0].input,
        r#"{"Path":"/project/README.md"}"#
    );

    // A missing transcript still returns the proven child, without steps.
    let second = read(
        profile,
        "call_22340266277043349042",
        Some(&batch(Some("Line Counter"), "Count lines in README.md")),
        &[],
    );
    assert_eq!(
        second,
        [NativeChildWork {
            conversation_id: sibling_id.to_owned(),
            role: "Line Counter".to_owned(),
            prompt: "Count lines in README.md".to_owned(),
            steps: None,
            truncated: false,
        }]
    );

    // An unknown id and a send_message id return nothing.
    assert!(read(profile, "call_unknown", None, &[]).is_empty());
    assert!(read(profile, "call_followup", None, &[]).is_empty());

    // Another child claiming the same tool call id makes ownership ambiguous.
    write_brain(
        profile,
        &[sibling_id, ".system_generated", "messages", "dup.json"],
        &json!({
            "sender": ROOT,
            "content": launch.prompt,
            "sourceMetadata": { "tool": { "toolCall": { "id": "call_11340266277043349041", "name": "invoke_subagent" } } },
        }),
    );
    assert!(read(profile, "call_11340266277043349041", None, &[]).is_empty());
}

#[test]
fn reads_legacy_disk_backed_swarm_worker_transcripts() {
    let profile = tempfile::tempdir().unwrap();
    let profile = profile.path();
    let batch_args = json!({
        "action": "add",
        "name": "shard",
        "brief": "Inspect shard",
        "tasks": ["First shard", "Second shard"],
    });
    // Listed out of label order, so the batch sorts its workers by label.
    write_swarm_worker(
        profile,
        "11111111-1111-4000-8000-111111111111",
        "shard-2",
        "call_batch",
        &batch_args,
        "shard-2 working",
    );
    write_swarm_worker(
        profile,
        "22222222-2222-4000-8000-222222222222",
        "shard-1",
        "call_batch",
        &batch_args,
        "shard-1 finished",
    );
    write_swarm_worker(
        profile,
        "33333333-3333-4000-8000-333333333333",
        "retired",
        "call_retired",
        &json!({ "action": "add", "name": "retired", "brief": "Old task" }),
        "stopped",
    );

    let children = read(profile, "call_batch", None, &[]);
    let launches: Vec<(&str, &str)> = children
        .iter()
        .map(|child| (child.role.as_str(), child.prompt.as_str()))
        .collect();
    assert_eq!(
        launches,
        [
            ("@shard-1", "Inspect shard\n\nFirst shard"),
            ("@shard-2", "Inspect shard\n\nSecond shard"),
        ]
    );
    assert_eq!(step_texts(&children[0]), ["shard-1 finished"]);
    assert_eq!(
        antigravity_subagent_launches(Some(&json!({ "action": "add", "name": "w", "n": 1e9 })))
            .map(|launches| launches.len()),
        Some(64)
    );
}

#[test]
fn shares_one_transcript_budget_across_the_batch() {
    let filler = json!({
        "step_index": 0,
        "type": "VIEW_FILE",
        "status": "DONE",
        "content": "x".repeat(1_000),
    })
    .to_string();
    let transcript = format!("{}\n", vec![filler; 300].join("\n"));
    let profile = make_profile(
        AppDataDir::Managed,
        |log_uri| {
            vec![
                (1, 15, planner_step(&["call-a"])),
                (
                    2,
                    127,
                    invoke_step("call-a", &vec![launch(); 16], &vec![(CHILD, log_uri); 16]),
                ),
            ]
        },
        Some(&transcript),
    );
    let children = read(profile.path(), &format!("{ROOT}:1"), None, &[]);
    assert_eq!(children.len(), 16);
    assert!(children.iter().all(|child| child.truncated));
    assert!(serde_json::to_string(&children).unwrap().len() < 600 * 1024);
}
