//! A scratch folder's path in recorded text. The recordings name it `/W`, as macOS and Linux
//! write a path. Windows writes `C:\…`, whose separators JSON doubles, and doubles again where a
//! text holds JSON of its own.

use regex::{Captures, Regex};
use serde_json::Value;

/// The characters of a file's name that also end no path in a sentence or in JSON.
const NAME: &str = r#"[^\\/:*?"<>|'\r\n]*"#;
/// How many times over a text may hold JSON in JSON.
const NESTED: u32 = 3;

/// `text` with every path in the folder at `root` written as the recordings write it, from
/// `name`: `C:\W\docs\a.md` is `/W/docs/a.md` for `/W`.
pub fn hide(text: &str, root: &str, name: &str) -> String {
    if !root.contains('\\') {
        return text.replace(root, name);
    }
    // Git prints `/` on Windows too.
    let mut text = text.replace(&root.replace('\\', "/"), name);
    for nested in (0..=NESTED).rev() {
        let separator = "\\".repeat(1 << nested);
        let written = regex::escape(&root.replace('\\', &separator));
        let quoted = regex::escape(&separator);
        #[expect(
            clippy::expect_used,
            reason = "the pattern is escaped text around one fixed, valid class"
        )]
        let paths = Regex::new(&format!("{written}((?:(?:{quoted}|/){NAME})*)"))
            .expect("valid path pattern");
        text = paths
            .replace_all(&text, |path: &Captures<'_>| {
                format!("{name}{}", path[1].replace(&separator, "/"))
            })
            .into_owned();
    }
    text
}

/// A recorded text for the folder at `root`: what [`hide`] took out put back, in the OS's own
/// form. JSON stays JSON, and a text that names no path stays as it was written.
pub fn show(text: &str, root: &str, name: &str) -> String {
    if !root.contains('\\') || !text.contains(name) {
        return text.replace(name, root);
    }
    match serde_json::from_str::<Value>(text) {
        Ok(mut value @ (Value::Array(_) | Value::Object(_))) => {
            show_in(&mut value, root, name);
            value.to_string()
        }
        _ => {
            #[expect(
                clippy::expect_used,
                reason = "the pattern is escaped text around one fixed, valid class"
            )]
            let paths = Regex::new(&format!("{}((?:/{NAME})*)", regex::escape(name)))
                .expect("valid path pattern");
            paths
                .replace_all(text, |path: &Captures<'_>| {
                    format!("{root}{}", path[1].replace('/', r"\"))
                })
                .into_owned()
        }
    }
}

fn show_in(value: &mut Value, root: &str, name: &str) {
    match value {
        Value::String(text) => *text = show(text, root, name),
        Value::Array(items) => items.iter_mut().for_each(|item| show_in(item, root, name)),
        Value::Object(fields) => fields
            .values_mut()
            .for_each(|field| show_in(field, root, name)),
        _ => {}
    }
}

#[test]
fn a_windows_folder_reads_as_the_recordings_write_it() {
    let root = r"C:\T\W 1";
    let nested =
        serde_json::json!({ "cwd": r"C:\T\W 1\docs\a b.md", "note": "it's \"C:\\T\\W 1\"" });
    let text = serde_json::json!({ "root": root, "payload": nested.to_string() }).to_string();
    let hidden = hide(&text, root, "/W");
    let recorded = serde_json::json!({
        "root": "/W",
        "payload": serde_json::json!({ "cwd": "/W/docs/a b.md", "note": "it's \"/W\"" }).to_string(),
    })
    .to_string();
    assert_eq!(hidden, recorded);
    assert_eq!(show(&recorded, root, "/W"), text);
    assert_eq!(hide("no C:/T/W 1/x here", root, "/W"), "no /W/x here");
    assert_eq!(show("/W/x", "/tmp/w", "/W"), "/tmp/w/x");
    let output = "{\n  \"stdout\": \"hi\"\n}\n";
    assert_eq!(show(output, root, "/W"), output);
}
