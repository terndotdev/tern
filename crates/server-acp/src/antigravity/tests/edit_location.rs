//! `AntigravityEditLocation.test.ts`.

use serde_json::{Value, json};

use crate::antigravity::{
    AntigravityEditPatch, PreEditFileReader, antigravity_edit_patch, read_antigravity_pre_edit_file,
};

const PATH: &str = "/workspace/app.ts";

fn file() -> String {
    (0..20)
        .map(|i| match i {
            9 => "const target = 10;".to_owned(),
            14 => "const other = 15;".to_owned(),
            _ => format!("const line{} = {};", i + 1, i + 1),
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn replace() -> Value {
    json!({ "TargetContent": "const target = 10;", "ReplacementContent": "const target = 100;" })
}

/// `{ ...base, ...extra }`.
fn with(base: Value, extra: Value) -> Value {
    let mut base = base;
    for (key, value) in extra.as_object().unwrap() {
        base[key] = value.clone();
    }
    base
}

fn header() -> String {
    format!("--- {PATH}\n+++ {PATH}\n")
}

fn patch(text: String) -> Option<AntigravityEditPatch> {
    Some(AntigravityEditPatch::Patch(text))
}

fn edit(raw_input: &Value, reader: Option<PreEditFileReader<'_>>) -> Option<AntigravityEditPatch> {
    antigravity_edit_patch(PATH, Some(raw_input), None, reader)
}

fn text_of(result: Option<AntigravityEditPatch>) -> String {
    match result {
        Some(AntigravityEditPatch::Patch(text)) => text,
        other => panic!("expected a patch, got {other:?}"),
    }
}

const OMITTED: Option<AntigravityEditPatch> = Some(AntigravityEditPatch::Omitted);

#[test]
fn finds_the_target_inside_the_announced_search_range_in_either_argument_casing() {
    let expected = format!(
        "{}@@ -10,1 +10,1 @@\n-const target = 10;\n+const target = 100;\n",
        header()
    );
    let file = file();
    let read = |_: &str| Some(file.clone());
    for raw_input in [
        with(replace(), json!({ "StartLine": 5, "EndLine": 20 })),
        json!({
            "target_content": "const target = 10;",
            "replacement_content": "const target = 100;",
            "start_line": 5,
            "end_line": 20,
        }),
        json!({ "replacement_chunks": [{
            "target_content": "const target = 10;",
            "replacement_content": "const target = 100;",
            "start_line": 5,
            "end_line": 20,
        }] }),
        // Like the runtime, a present PascalCase value wins, and a 0 line means unspecified.
        with(
            replace(),
            json!({ "target_content": "const other = 15;", "StartLine": 5, "EndLine": 0 }),
        ),
    ] {
        assert_eq!(
            edit(&raw_input, Some(&read)),
            patch(expected.clone()),
            "{raw_input}"
        );
    }
    let locations = json!([{ "path": PATH, "line": 5 }]);
    for raw_input in [replace(), json!({ "ReplacementChunks": [replace()] })] {
        assert_eq!(
            antigravity_edit_patch(PATH, Some(&raw_input), Some(&locations), Some(&read)),
            patch(expected.clone())
        );
    }
    // A hunk replaces whole lines, so a match inside a line is not a placement.
    let inside = text_of(edit(
        &json!({ "TargetContent": "10", "ReplacementContent": "100" }),
        Some(&read),
    ));
    assert!(
        inside
            .lines()
            .any(|line| line.ends_with(" snippet, line unknown"))
    );
    // The range start is not the target's line: without the file, or outside the range, it stays
    // unplaced.
    let snippet = format!(
        "{}@@ -1,1 +1,1 @@ snippet, line unknown\n-const target = 10;\n+const target = 100;\n",
        header()
    );
    let ranged = with(replace(), json!({ "StartLine": 5, "EndLine": 20 }));
    assert_eq!(edit(&ranged, None), patch(snippet.clone()));
    let after = with(replace(), json!({ "StartLine": 11, "EndLine": 20 }));
    assert_eq!(edit(&after, Some(&read)), patch(snippet));
}

#[test]
fn finds_an_unannounced_snippet_in_the_pre_edit_file() {
    let expected = format!(
        "{}@@ -10,1 +10,1 @@\n-const target = 10;\n+const target = 100;\n",
        header()
    );
    let file = file();
    assert_eq!(
        edit(&replace(), Some(&|_: &str| Some(file.clone()))),
        patch(expected.clone())
    );
    let crlf = file.replace('\n', "\r\n");
    let read_crlf = |_: &str| Some(crlf.clone());
    assert_eq!(edit(&replace(), Some(&read_crlf)), patch(expected.clone()));
    // A target written with CRLF previews the same lines, without carriage returns.
    let crlf_target = json!({
        "TargetContent": "const target = 10;\r\n",
        "ReplacementContent": "const target = 100;\r\n",
    });
    assert_eq!(edit(&crlf_target, Some(&read_crlf)), patch(expected));
    // A change to the line ending alone has no LF hunk to place.
    let ending_only = json!({
        "TargetContent": "const target = 10;\r\n",
        "ReplacementContent": "const target = 10;\n",
    });
    assert_eq!(edit(&ending_only, Some(&read_crlf)), OMITTED);
    assert_eq!(edit(&ending_only, None), OMITTED);
    // A multi-line target written with LF still finds its lines in a CRLF file.
    let multi = text_of(edit(
        &json!({
            "TargetContent": "const line9 = 9;\nconst target = 10;",
            "ReplacementContent": "const line9 = 9;\nconst target = 100;",
        }),
        Some(&read_crlf),
    ));
    assert!(
        multi.lines().any(|line| line == "@@ -9,2 +9,2 @@"),
        "{multi}"
    );
}

#[test]
fn omits_the_preview_when_a_chunk_adds_or_removes_a_line_break_at_its_end() {
    // Whether that splits or joins lines depends on what follows the match.
    let file = file();
    for (target, replacement) in [
        ("const line3 = 3;", "x\n"),
        ("const line3 = 3;\n", "x"),
        ("const line20 = 20;", "x\n"),
        // Clearing the last line of a file with no final newline removes the line.
        ("const line20 = 20;", ""),
    ] {
        let raw_input = json!({ "TargetContent": target, "ReplacementContent": replacement });
        assert_eq!(
            edit(&raw_input, Some(&|_: &str| Some(file.clone()))),
            OMITTED
        );
    }
}

#[test]
fn labels_repeated_or_unmatched_snippets_instead_of_placing_them_at_line_1() {
    let snippet = format!(
        "{}@@ -1,1 +1,1 @@ snippet, line unknown\n-const target = 10;\n+const target = 100;\n",
        header()
    );
    let file = file();
    let twice = format!("{file}\n{file}");
    let readers: [PreEditFileReader<'_>; 3] = [
        &|_| Some(twice.clone()),
        &|_| Some("unrelated\n".to_owned()),
        &|_| None,
    ];
    for read in readers {
        assert_eq!(edit(&replace(), Some(read)), patch(snippet.clone()));
    }
    assert_eq!(edit(&replace(), None), patch(snippet));
}

#[test]
fn places_each_replacement_chunk_and_shifts_later_chunks_by_earlier_line_changes() {
    let file = file();
    let raw_input = json!({ "ReplacementChunks": [
        {
            "TargetContent": "const other = 15;\n",
            "ReplacementContent": "const other = 150;\n",
            "StartLine": 15,
            "EndLine": 15,
        },
        {
            "TargetContent": "const target = 10;\n",
            "ReplacementContent": "const target = 100;\nconst added = 1;\n",
            "StartLine": 10,
            "EndLine": 10,
        },
    ] });
    let expected = [
        header().trim_end(),
        "@@ -10,1 +10,2 @@",
        "-const target = 10;",
        "+const target = 100;",
        "+const added = 1;",
        "@@ -15,1 +16,1 @@",
        "-const other = 15;",
        "+const other = 150;",
        "",
    ]
    .join("\n");
    assert_eq!(
        edit(&raw_input, Some(&|_: &str| Some(file.clone()))),
        patch(expected)
    );
}

#[test]
fn omits_the_preview_when_only_some_chunks_can_be_placed() {
    let file = file();
    let raw_input = json!({ "ReplacementChunks": [
        {
            "TargetContent": "const target = 10;\n",
            "ReplacementContent": "const target = 100;\n",
            "StartLine": 10,
            "EndLine": 10,
        },
        { "TargetContent": "missing", "ReplacementContent": "still missing" },
    ] });
    assert_eq!(
        edit(&raw_input, Some(&|_: &str| Some(file.clone()))),
        OMITTED
    );
}

#[test]
fn leaves_whole_file_writes_and_unknown_inputs_to_the_generic_diff() {
    assert_eq!(edit(&json!({ "CodeContent": "x" }), None), None);
    assert_eq!(antigravity_edit_patch(PATH, None, None, None), None);
}

#[test]
fn omits_the_preview_once_an_edit_exceeds_the_shared_diff_budget() {
    let lines = |prefix: &str, count: usize| {
        (0..count)
            .map(|index| format!("{prefix} {index} {}", "x".repeat(8)))
            .collect::<Vec<_>>()
            .join("\n")
    };
    // A 7,000-line wholesale replacement, as one chunk.
    let wholesale = json!({
        "TargetContent": lines("old", 7_000),
        "ReplacementContent": lines("new", 7_000),
        "StartLine": 1,
    });
    assert_eq!(edit(&wholesale, None), OMITTED);
    // Chunks that each fit, but not together.
    let chunk = |start: usize| {
        json!({
            "TargetContent": lines(&format!("old-{start}"), 300),
            "ReplacementContent": lines(&format!("new-{start}"), 300),
            "StartLine": start,
        })
    };
    let together = json!({ "ReplacementChunks": [chunk(1), chunk(1_000)] });
    assert_eq!(edit(&together, None), OMITTED);
    // Text over the size limit is not diffed at all.
    let large = json!({
        "TargetContent": "a".repeat(200_000),
        "ReplacementContent": "b".repeat(100_000),
        "StartLine": 1,
    });
    assert_eq!(edit(&large, None), OMITTED);
    let one = text_of(edit(&json!({ "ReplacementChunks": [chunk(1)] }), None));
    assert!(
        one.lines()
            .any(|line| line.starts_with("@@ -1,300 +1,300 @@"))
    );
}

#[test]
fn reads_only_small_regular_files_before_an_edit() {
    let folder = tempfile::tempdir().unwrap();
    let small = folder.path().join("small.ts");
    std::fs::write(&small, "const a = 1;\r\n").unwrap();
    assert_eq!(
        read_antigravity_pre_edit_file(small.to_str().unwrap()).as_deref(),
        Some("const a = 1;\r\n")
    );
    let large = folder.path().join("large.ts");
    std::fs::write(&large, "x".repeat(1024 * 1024 + 1)).unwrap();
    assert_eq!(
        read_antigravity_pre_edit_file(large.to_str().unwrap()),
        None
    );
    assert_eq!(
        read_antigravity_pre_edit_file(folder.path().to_str().unwrap()),
        None
    );
    let missing = folder.path().join("missing.ts");
    assert_eq!(
        read_antigravity_pre_edit_file(missing.to_str().unwrap()),
        None
    );
}
