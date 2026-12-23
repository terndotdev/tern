//! `tern_panel_open`, tern's own: one tool that opens any tab of the panel
//! beside the calling thread, in the tern app that shows the thread
//! (`Operation::OpenPanel`). A browser tab goes the way `preview_open` does.

use std::path::{Component, Path};
use std::time::Duration;

use serde_json::{Map, Value, json};
use tern_protocol::preview_automation::{Operation, PanelOpened, PanelTarget};
use tern_server_files::{ServerPaths, node};

use super::{AgentTools, ToolResult, text};

pub(crate) const TOOL: &str = "tern_panel_open";

/// A side chat shows once the server forked it, for which the app waits 20
/// seconds.
const TIMEOUT: Duration = Duration::from_secs(25);

/// Why `work-board` opens nothing: tern removed the board, and what it
/// showed is elsewhere, which no panel tab opens.
const WORK_BOARD_GONE: &str = "There is no work board any more: tern removed it. The sidebar lists the threads, and the Pull Requests and Issues pages, which the user opens from the sidebar's footer, list the project's pull requests and issues with the agent state of the threads on them. No panel tab opens those pages; tell the user where to find them instead.";

/// The inputs only one tab takes.
const ONLY: [(&str, &str); 5] = [
    ("path", "file"),
    ("line", "file"),
    ("terminalId", "terminal"),
    ("newTerminal", "terminal"),
    ("url", "preview"),
];

/// What a tool's input asks for, whose shape the tool's schema checked.
#[derive(Debug, PartialEq)]
enum Asked {
    Panel(PanelTarget),
    Preview(Value),
}

impl AgentTools<'_> {
    pub(crate) async fn open_panel(&self, input: &Value) -> ToolResult {
        let Some(thread) = self.caller.thread_id() else {
            return Err("Only a tern thread's agent has a panel.".to_owned());
        };
        let mut panel = match asked(input)? {
            Asked::Panel(panel) => panel,
            Asked::Preview(input) => {
                let status = self.preview_status("preview_open", &input).await?;
                return Ok(named("preview", status));
            }
        };
        // Only a run under way changes what the user sees.
        let shell = self.caller_shell(true).await?;
        if let PanelTarget::File { path, .. } = &mut panel {
            let (folder, server) = (self.workspace(&shell).await?, self.paths.clone());
            let wanted = std::mem::take(path);
            *path = tokio::task::spawn_blocking(move || in_folder(&wanted, &folder, &server))
                .await
                .map_err(|error| error.to_string())??;
        }
        let file = match &panel {
            PanelTarget::File { path, .. } => Some(path.clone()),
            _ => None,
        };
        let answer = self
            .previews
            .request(thread, None, Operation::OpenPanel { panel }, TIMEOUT)
            .await?;
        let opened = serde_json::from_value::<PanelOpened>(answer)
            .map_err(|_| super::preview::malformed())?;
        let mut opened = serde_json::to_value(opened).map_err(|error| error.to_string())?;
        if let Some(file) = file {
            opened["path"] = file.into();
        }
        Ok(named(text(input, "tab"), opened))
    }
}

/// Why `input` asks for a tab tern no longer has, which the tool's schema
/// no longer lists: an agent that learned the old list still gets a plain
/// answer rather than a schema error.
pub(crate) fn retired(input: &Value) -> Option<&'static str> {
    (text(input, "tab") == "work-board").then_some(WORK_BOARD_GONE)
}

/// `answer` with the tab it is about first.
fn named(tab: &str, answer: Value) -> Value {
    let mut said = Map::from_iter([("tab".to_owned(), json!(tab))]);
    if let Value::Object(answer) = answer {
        said.extend(answer);
    }
    Value::Object(said)
}

fn asked(input: &Value) -> Result<Asked, String> {
    let tab = text(input, "tab");
    if let Some((field, of)) = ONLY.iter().find(|(field, of)| {
        !matches!(input[*field], Value::Null | Value::Bool(false)) && *of != tab
    }) {
        return Err(format!(
            "{field} goes with tab {of:?}, not {tab:?}. Leave it out."
        ));
    }
    let string = |field: &str| input[field].as_str().map(str::to_owned);
    Ok(Asked::Panel(match tab {
        "explorer" => PanelTarget::Explorer,
        "search" => PanelTarget::Search,
        "source-control" => PanelTarget::SourceControl,
        "changes" => PanelTarget::Changes,
        "pull-request" => PanelTarget::PullRequest,
        "device" => PanelTarget::Device,
        "docker" => PanelTarget::Docker,
        "mac-app" => PanelTarget::MacApp,
        "side-chat" => PanelTarget::SideChat,
        "file" => PanelTarget::File {
            path: string("path").ok_or("Pass path: the file to show.")?,
            line: input["line"]
                .as_u64()
                .and_then(|line| u32::try_from(line).ok()),
        },
        "terminal" => {
            let (terminal_id, fresh) = (string("terminalId"), input["newTerminal"] == true);
            if terminal_id.is_some() && fresh {
                return Err("Pass terminalId or newTerminal, not both.".to_owned());
            }
            PanelTarget::Terminal { terminal_id, fresh }
        }
        "preview" => {
            return Ok(Asked::Preview(match string("url") {
                Some(url) => json!({ "url": url }),
                None => json!({}),
            }));
        }
        _ => return Err(format!("There is no panel tab {tab:?}.")),
    }))
}

/// `path`, a file in `folder`, from that folder, links followed, so neither
/// `..` nor a link leads outside. What is outside is not told apart from what
/// does not exist.
fn in_folder(path: &str, folder: &Path, server: &ServerPaths) -> Result<String, String> {
    let folder = tern_server_files::canonicalize(folder)
        .map_err(|_| "This thread's folder cannot be read.".to_owned())?;
    let outside = || {
        format!(
            "{path} is not a file in this thread's folder, {}. Only files from there open in the panel.",
            folder.display()
        )
    };
    let asked = folder.join(path);
    if node::is_on_unknown_share(
        &asked.to_string_lossy(),
        &[folder.to_string_lossy().into_owned()],
    ) {
        return Err(outside());
    }
    let real = tern_server_files::canonicalize(asked).map_err(|_| outside())?;
    // With `/` between its names on every OS, as the panel's files are named.
    let inside = real
        .strip_prefix(&folder)
        .ok()
        .and_then(|inside| {
            inside
                .components()
                .map(|part| match part {
                    Component::Normal(name) => name.to_str(),
                    _ => None,
                })
                .collect::<Option<Vec<_>>>()
        })
        .filter(|_| real.to_str().is_some_and(|real| !server.is_internal(real)))
        .ok_or_else(outside)?
        .join("/");
    if real.is_dir() {
        return Err(format!(
            "{path} is a folder. Pass a file, or open the explorer tab."
        ));
    }
    if !real.is_file() {
        return Err(outside());
    }
    Ok(inside)
}

#[cfg(test)]
mod tests;
