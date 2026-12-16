//! What kind of action a tool call is, and the summary and detail it shows: the command it
//! ran, the files it touched and what it searched for (`classifyToolActivity`,
//! `deriveToolActivityPresentation`).

use std::collections::HashSet;
use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Map, Value};
use tern_server_wire::schema::{is_js_whitespace, js_trim};

use super::{as_record, as_trimmed_string, js_regex, record_has_keys, trimmed};

/// `normalizeCommandValue`: a command given as a string or as its parts.
fn normalize_command_value(value: Option<&Value>) -> Option<String> {
    if let Some(direct) = as_trimmed_string(value) {
        return Some(direct.to_owned());
    }
    let parts: Vec<&str> = value?
        .as_array()?
        .iter()
        .filter_map(|entry| as_trimmed_string(Some(entry)))
        .collect();
    (!parts.is_empty()).then(|| parts.join(" "))
}

static TRAILING_EXIT_CODE: LazyLock<Regex> =
    LazyLock::new(|| js_regex(r"(?si)^(?P<output>.*?)(?:{s}*<exited with exit code [0-9]+>){s}*$"));

/// `stripTrailingExitCode`: a command's output without the exit code line some agents append.
fn strip_trailing_exit_code(value: Option<&str>) -> Option<String> {
    let trimmed = trimmed(value)?;
    let output = match TRAILING_EXIT_CODE.captures(trimmed) {
        Some(captures) => js_trim(captures.name("output").map_or("", |output| output.as_str())),
        None => trimmed,
    };
    (!output.is_empty()).then(|| output.to_owned())
}

#[expect(
    clippy::expect_used,
    reason = "the fixed expression matches literal backticks around one nonempty negated character class"
)]
static BACKTICKED: LazyLock<Regex> = LazyLock::new(|| Regex::new("`([^`]+)`").expect("valid"));

/// `extractCommandFromTitle`: the first backticked span of a title.
fn extract_command_from_title(title: Option<&str>) -> Option<String> {
    let captures = BACKTICKED.captures(title?)?;
    let command = js_trim(captures.get(1)?.as_str());
    (!command.is_empty()).then(|| command.to_owned())
}

/// `record?.[key]`.
fn field<'a>(record: Option<&'a Map<String, Value>>, key: &str) -> Option<&'a Value> {
    record?.get(key)
}

/// `extractToolCommand`.
fn extract_tool_command(data: Option<&Map<String, Value>>, title: Option<&str>) -> Option<String> {
    let item = as_record(field(data, "item"));
    let item_input = as_record(field(item, "input"));
    let item_result = as_record(field(item, "result"));
    let raw_input = as_record(field(data, "rawInput"));
    let direct = [
        field(item, "command"),
        field(item_input, "command"),
        field(item_result, "command"),
        field(data, "command"),
        field(raw_input, "command"),
    ]
    .into_iter()
    .find_map(normalize_command_value);
    if direct.is_some() {
        return direct;
    }
    let executable = as_trimmed_string(field(raw_input, "executable"));
    let args = normalize_command_value(field(raw_input, "args"));
    match (executable, args) {
        (Some(executable), Some(args)) => Some(format!("{executable} {args}")),
        (Some(executable), None) => Some(executable.to_owned()),
        (None, _) => extract_command_from_title(title),
    }
}

const PATH_KEYS: [&str; 8] = [
    "path",
    "filePath",
    "file_path",
    "relativePath",
    "filename",
    "fileName",
    "newPath",
    "oldPath",
];

const NESTED_PATH_KEYS: [&str; 7] = [
    "locations",
    "item",
    "input",
    "result",
    "rawInput",
    "data",
    "changes",
];

const MAX_PATHS: usize = 8;

/// `collectPaths`: up to eight distinct paths, at most four levels down.
fn collect_paths(value: &Value, paths: &mut Vec<String>, seen: &mut HashSet<String>, depth: u32) {
    if depth > 4 || paths.len() >= MAX_PATHS {
        return;
    }
    if let Some(entries) = value.as_array() {
        for entry in entries {
            collect_paths(entry, paths, seen, depth + 1);
            if paths.len() >= MAX_PATHS {
                return;
            }
        }
        return;
    }
    if let Some(record) = value.as_object() {
        collect_record_paths(record, paths, seen, depth);
    }
}

/// `collectPaths` on a record.
fn collect_record_paths(
    record: &Map<String, Value>,
    paths: &mut Vec<String>,
    seen: &mut HashSet<String>,
    depth: u32,
) {
    if depth > 4 || paths.len() >= MAX_PATHS {
        return;
    }
    for key in PATH_KEYS {
        let Some(candidate) = as_trimmed_string(record.get(key)) else {
            continue;
        };
        if !seen.insert(candidate.to_owned()) {
            continue;
        }
        paths.push(candidate.to_owned());
        if paths.len() >= MAX_PATHS {
            return;
        }
    }
    for key in NESTED_PATH_KEYS {
        let Some(nested) = record.get(key) else {
            continue;
        };
        collect_paths(nested, paths, seen, depth + 1);
        if paths.len() >= MAX_PATHS {
            return;
        }
    }
}

/// `collectToolFilePaths`: the files a tool call names, first found first.
pub fn collect_tool_file_paths(data: Option<&Value>) -> Vec<String> {
    let mut paths = Vec::new();
    if let Some(data) = data {
        collect_paths(data, &mut paths, &mut HashSet::new(), 0);
    }
    paths
}

static SPACE_RUN: LazyLock<Regex> = LazyLock::new(|| js_regex("{s}+"));
static PROGRESS_SUFFIX: LazyLock<Regex> =
    LazyLock::new(|| js_regex(r"(?i){s}+(?:complete|completed|started){s}*$"));

/// `normalizeEquivalentValue`.
fn normalize_equivalent_value(value: Option<&str>) -> Option<String> {
    let trimmed = trimmed(value)?;
    let spaced = SPACE_RUN.replace_all(trimmed, " ");
    let bare = PROGRESS_SUFFIX.replace(&spaced, "");
    Some(js_trim(&bare).to_owned())
}

/// `isEquivalent`: the same text once spacing, case and a progress word are set aside.
fn is_equivalent(left: Option<&str>, right: Option<&str>) -> bool {
    let left = normalize_equivalent_value(left).map(|value| value.to_lowercase());
    let right = normalize_equivalent_value(right).map(|value| value.to_lowercase());
    left.is_some() && left == right
}

/// `ToolActivityAction`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolActivityAction {
    Command,
    Read,
    FileChange,
    Search,
    Other,
}

impl ToolActivityAction {
    /// The name upstream gives the action.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Command => "command",
            Self::Read => "read",
            Self::FileChange => "file_change",
            Self::Search => "search",
            Self::Other => "other",
        }
    }
}

/// `toolNameToken`: a bare tool name, lowercased without separators. Namespaced names, such as
/// an MCP server's tools, have none.
fn tool_name_token(value: Option<&str>) -> Option<String> {
    let trimmed = trimmed(value)?;
    if trimmed.contains("__") || trimmed.contains(['.', '/']) {
        return None;
    }
    let bare: String = trimmed
        .chars()
        .filter(|c| *c != '_' && *c != '-' && !is_js_whitespace(*c))
        .collect();
    Some(bare.to_lowercase())
}

/// The input of [`classify_tool_activity`].
#[derive(Debug, Clone, Copy, Default)]
pub struct ClassifyToolActivityInput<'a> {
    /// `ToolLifecycleItemType`.
    pub item_type: Option<&'a str>,
    pub request_kind: Option<&'a str>,
    /// Not read: a title never decides the action.
    pub title: Option<&'a str>,
    pub data: Option<&'a Map<String, Value>>,
}

/// `classifyToolActivity`: the action a call is, from its item type, request kind, ACP `kind` and
/// tool name, never from its title.
pub fn classify_tool_activity(input: ClassifyToolActivityInput<'_>) -> ToolActivityAction {
    let field = |key: &str| input.data.and_then(|data| data.get(key));
    let request_kind = trimmed(input.request_kind).map(str::to_lowercase);
    let request_kind = request_kind.as_deref();
    let kind = as_trimmed_string(field("kind")).map(str::to_lowercase);
    let kind = kind.as_deref();
    let tool_name =
        tool_name_token(as_trimmed_string(field("toolName")).or_else(|| {
            as_trimmed_string(as_record(field("item")).and_then(|item| item.get("tool")))
        }));
    let tool_name = tool_name.as_deref();

    match input.item_type {
        Some("command_execution") => return ToolActivityAction::Command,
        Some("image_view") => return ToolActivityAction::Read,
        Some("file_change") => return ToolActivityAction::FileChange,
        Some("web_search") => return ToolActivityAction::Search,
        _ => {}
    }
    if request_kind == Some("command") || kind == Some("execute") {
        return ToolActivityAction::Command;
    }
    if request_kind == Some("file-change")
        || matches!(kind, Some("edit" | "move" | "delete" | "write"))
    {
        return ToolActivityAction::FileChange;
    }
    if kind == Some("search") || matches!(tool_name, Some("find" | "grep" | "glob" | "rg" | "ls")) {
        return ToolActivityAction::Search;
    }
    if request_kind == Some("file-read") || kind == Some("read") {
        return ToolActivityAction::Read;
    }
    if matches!(tool_name, Some("terminal" | "bash" | "shell")) {
        return ToolActivityAction::Command;
    }
    if matches!(tool_name, Some("read" | "readfile")) {
        return ToolActivityAction::Read;
    }
    ToolActivityAction::Other
}

const SEARCH_QUERY_KEYS: [&str; 6] = ["pattern", "query", "searchTerm", "regex", "grep", "needle"];
const SEARCH_GLOB_KEYS: [&str; 6] = [
    "glob",
    "globPattern",
    "glob_pattern",
    "include",
    "filePattern",
    "file_pattern",
];
const SEARCH_TARGET_KEYS: [&str; 6] = [
    "path",
    "target_directory",
    "targetDirectory",
    "directory",
    "cwd",
    "root",
];

/// `firstInputString`.
fn first_input_string<'a>(
    record: Option<&'a Map<String, Value>>,
    keys: &[&str],
) -> Option<&'a str> {
    let record = record?;
    keys.iter()
        .find_map(|key| as_trimmed_string(record.get(*key)))
}

/// `searchInputRecord`: the first nonempty input record, else the data itself.
fn search_input_record(data: Option<&Map<String, Value>>) -> Option<&Map<String, Value>> {
    let item = as_record(field(data, "item"));
    [
        field(data, "rawInput"),
        field(data, "input"),
        field(item, "input"),
    ]
    .into_iter()
    .map(as_record)
    .find(|record| record_has_keys(*record))
    .flatten()
    .or(data)
}

/// `searchTargetName`: the last named part of a path.
fn search_target_name(value: Option<&str>) -> Option<&str> {
    value?
        .split(['\\', '/'])
        .rfind(|part| !part.is_empty() && *part != ".")
}

/// What a search call looked for, and where.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SearchToolLabelParts {
    pub query: Option<String>,
    pub glob: Option<String>,
    pub target: Option<String>,
}

/// `searchToolLabelParts`.
pub fn search_tool_label_parts(data: Option<&Map<String, Value>>) -> SearchToolLabelParts {
    let input = search_input_record(data);
    SearchToolLabelParts {
        query: first_input_string(input, &SEARCH_QUERY_KEYS).map(str::to_owned),
        glob: first_input_string(input, &SEARCH_GLOB_KEYS).map(str::to_owned),
        target: search_target_name(first_input_string(input, &SEARCH_TARGET_KEYS))
            .map(str::to_owned),
    }
}

/// `formatSearchToolLabel`: the English label of a search call.
pub fn format_search_tool_label(data: Option<&Map<String, Value>>) -> Option<String> {
    let SearchToolLabelParts {
        query,
        glob,
        target,
    } = search_tool_label_parts(data);
    Some(match (query, glob, target) {
        (Some(query), _, Some(target)) => format!("Searched {query} in {target}"),
        (_, Some(glob), Some(target)) => format!("Searched files {glob} in {target}"),
        (_, Some(glob), None) => format!("Searched files {glob}"),
        (Some(query), None, None) => format!("Searched {query}"),
        (None, None, Some(target)) => format!("Searched in {target}"),
        (None, None, None) => return None,
    })
}

/// `formatReadToolLabel`: the English label of a read call.
pub fn format_read_tool_label(path: &str, extra_count: usize) -> String {
    let trimmed = js_trim(path);
    let suffix = if extra_count > 0 {
        format!(" +{extra_count} more")
    } else {
        String::new()
    };
    if trimmed.is_empty() {
        format!("Read file{suffix}")
    } else {
        format!("Read {trimmed}{suffix}")
    }
}

/// The input of [`derive_tool_activity_presentation`].
#[derive(Debug, Clone, Copy, Default)]
pub struct ToolActivityPresentationInput<'a> {
    /// `ToolLifecycleItemType`.
    pub item_type: Option<&'a str>,
    pub title: Option<&'a str>,
    pub detail: Option<&'a str>,
    pub data: Option<&'a Value>,
    pub fallback_summary: Option<&'a str>,
}

/// `ToolActivityPresentation`: the summary a tool call shows, and its detail.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolActivityPresentation {
    pub summary: String,
    pub detail: Option<String>,
}

/// `deriveToolActivityPresentation`.
pub fn derive_tool_activity_presentation(
    input: ToolActivityPresentationInput<'_>,
) -> ToolActivityPresentation {
    let title = trimmed(input.title);
    let detail = strip_trailing_exit_code(trimmed(input.detail));
    let fallback_summary = trimmed(input.fallback_summary).unwrap_or("Tool");
    let data = as_record(input.data);
    let presentation =
        |summary: String, detail: Option<String>| ToolActivityPresentation { summary, detail };

    match classify_tool_activity(ClassifyToolActivityInput {
        item_type: input.item_type,
        request_kind: None,
        title,
        data,
    }) {
        ToolActivityAction::Command => {
            presentation("Ran command".to_owned(), extract_tool_command(data, title))
        }
        ToolActivityAction::Read => match primary_path(data) {
            Some(path) => presentation(format_read_tool_label(&path, 0), None),
            None => presentation("Read file".to_owned(), None),
        },
        ToolActivityAction::FileChange => {
            presentation("Changed files".to_owned(), primary_path(data))
        }
        ToolActivityAction::Search => presentation(
            format_search_tool_label(data).unwrap_or_else(|| "Searched files".to_owned()),
            None,
        ),
        ToolActivityAction::Other => {
            let summary = title.unwrap_or(fallback_summary).to_owned();
            match detail {
                Some(detail)
                    if !is_equivalent(Some(&detail), title)
                        && !is_equivalent(Some(&detail), Some(fallback_summary)) =>
                {
                    presentation(summary, Some(detail))
                }
                _ => presentation(summary, None),
            }
        }
    }
}

/// `extractPrimaryPath`.
fn primary_path(data: Option<&Map<String, Value>>) -> Option<String> {
    let mut paths = Vec::new();
    if let Some(data) = data {
        collect_record_paths(data, &mut paths, &mut HashSet::new(), 0);
    }
    paths.into_iter().next()
}

#[cfg(test)]
mod tests;
