//! Opening a file or folder of the server's machine in an editor there.
//!
//! Ported from `upstream/packages/contracts/src/editor.ts`: the editors a
//! server can launch, `LaunchEditorInput` and the launcher's errors. Remote
//! open links (`remoteScheme`, `buildRemoteOpenUrl`) are left out: tern opens
//! a file on the server that read it.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Takes a [`LaunchEditorInput`] and answers nothing. A failure is a
/// [`LaunchError`].
pub const OPEN_IN_EDITOR: &str = "shell.openInEditor";

/// The id of the editor that is the system's file manager, such as Finder.
pub const FILE_MANAGER: &str = "file-manager";

/// How an editor takes a position in a file (`EditorLaunchStyle`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LaunchStyle {
    /// The path, with `:line:column` after it.
    DirectPath,
    /// `--goto path:line:column`, as VS Code takes it.
    Goto,
    /// `--line line --column column path`, as JetBrains IDEs take it.
    LineColumn,
}

/// An editor a server can open files in.
#[derive(Debug, PartialEq, Eq)]
pub struct Editor {
    pub id: &'static str,
    pub label: &'static str,
    /// The commands that start it, the first one preferred. `None` for the
    /// file manager, which each system opens its own way.
    pub commands: Option<&'static [&'static str]>,
    /// What goes before the file on every launch.
    pub base_args: &'static [&'static str],
    pub launch_style: LaunchStyle,
}

const fn editor(
    id: &'static str,
    label: &'static str,
    commands: &'static [&'static str],
    launch_style: LaunchStyle,
) -> Editor {
    Editor {
        id,
        label,
        commands: Some(commands),
        base_args: &[],
        launch_style,
    }
}

use LaunchStyle::{DirectPath, Goto, LineColumn};

/// Every editor, in the order upstream lists them and its picker shows them.
pub static EDITORS: [Editor; 21] = [
    Editor {
        // File and workspace opens must target the IDE even when the Agents
        // Window is active.
        base_args: &["--classic"],
        ..editor("cursor", "Cursor", &["cursor"], Goto)
    },
    editor("trae", "Trae", &["trae"], Goto),
    Editor {
        base_args: &["ide"],
        ..editor("kiro", "Kiro", &["kiro"], Goto)
    },
    editor("vscode", "VS Code", &["code"], Goto),
    editor(
        "vscode-insiders",
        "VS Code Insiders",
        &["code-insiders"],
        Goto,
    ),
    editor("vscodium", "VSCodium", &["codium"], Goto),
    editor("zed", "Zed", &["zed", "zeditor"], DirectPath),
    // The IDE ships antigravity-ide; agy is the standalone CLI.
    editor(
        "antigravity",
        "Antigravity",
        &["antigravity-ide", "agy-ide"],
        Goto,
    ),
    editor("idea", "IntelliJ IDEA", &["idea"], LineColumn),
    editor("aqua", "Aqua", &["aqua"], LineColumn),
    editor("clion", "CLion", &["clion"], LineColumn),
    editor("datagrip", "DataGrip", &["datagrip"], LineColumn),
    editor("dataspell", "DataSpell", &["dataspell"], LineColumn),
    editor("goland", "GoLand", &["goland"], LineColumn),
    editor("phpstorm", "PhpStorm", &["phpstorm"], LineColumn),
    editor("pycharm", "PyCharm", &["pycharm"], LineColumn),
    editor("rider", "Rider", &["rider"], LineColumn),
    editor("rubymine", "RubyMine", &["rubymine"], LineColumn),
    editor("rustrover", "RustRover", &["rustrover"], LineColumn),
    editor("webstorm", "WebStorm", &["webstorm"], LineColumn),
    Editor {
        id: FILE_MANAGER,
        label: "File Manager",
        commands: None,
        base_args: &[],
        launch_style: DirectPath,
    },
];

/// The editor `id` names, if tern knows it.
pub fn find(id: &str) -> Option<&'static Editor> {
    EDITORS.iter().find(|editor| editor.id == id)
}

/// How a file manager shows a file in its folder
/// (`FileManagerRevealKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RevealKind {
    Finder,
    FileExplorer,
    Files,
}

/// A place in a file, counted from one.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Position {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub column: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LaunchEditorInput {
    /// The file or folder to open, an absolute path or one under `~/`.
    pub cwd: String,
    /// An [`Editor`]'s id.
    pub editor: String,
    /// Where in the file. With it, `cwd` is an exact path, and an empty one
    /// opens it at no place; without it, a `:line:column` at the end of
    /// `cwd` is read as the place.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub position: Option<Position>,
    /// The workspace the file belongs to; JetBrains IDEs open a positioned
    /// file in this project.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_root: Option<String>,
    /// Shows the file in its folder, for the file manager only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reveal: Option<bool>,
}

/// Why a server could not open an editor (`ExternalLauncherError`). Each is
/// encoded as upstream's tagged error.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "_tag")]
pub enum LaunchError {
    #[serde(rename = "ExternalLauncherUnknownEditorError")]
    UnknownEditor { editor: String },
    #[serde(rename = "ExternalLauncherUnsupportedEditorError")]
    UnsupportedEditor { editor: String },
    #[serde(rename = "ExternalLauncherCommandNotFoundError")]
    CommandNotFound { editor: String, command: String },
    #[serde(rename = "ExternalLauncherUnsupportedTargetError")]
    UnsupportedTarget { editor: String },
    #[serde(rename = "ExternalLauncherRevealTargetMissingError")]
    RevealTargetMissing { editor: String, target: String },
    #[serde(rename = "ExternalLauncherEditorSpawnError")]
    EditorSpawn {
        command: String,
        args: Vec<String>,
        /// What failed, as the server described it: an object with a
        /// `message`.
        #[serde(default)]
        cause: Box<Value>,
        editor: String,
        target: String,
    },
}

impl LaunchError {
    /// The error a server encoded in `error`, if it is one of these.
    pub fn from_server(error: &Value) -> Option<Self> {
        Self::deserialize(error).ok()
    }

    /// What upstream's error says, in English.
    pub fn message(&self) -> String {
        match self {
            Self::UnknownEditor { editor } => format!("Unknown editor: {editor}"),
            Self::UnsupportedEditor { editor } => format!("Unsupported editor: {editor}"),
            Self::CommandNotFound { command, .. } => format!("Editor command not found: {command}"),
            Self::UnsupportedTarget { editor } => {
                format!("{editor} cannot open a path containing line breaks or double quotes")
            }
            Self::RevealTargetMissing { target, .. } => {
                format!("No file or folder exists at {target}")
            }
            Self::EditorSpawn {
                command,
                args,
                editor,
                target,
                ..
            } => {
                let line = std::iter::once(command.as_str())
                    .chain(args.iter().map(String::as_str))
                    .collect::<Vec<_>>()
                    .join(" ");
                format!("Failed to launch '{target}' in {editor} with '{line}'")
            }
        }
    }

    /// Why a launch failed to start, when the server said.
    pub fn cause(&self) -> Option<&str> {
        match self {
            Self::EditorSpawn { cause, .. } => cause
                .get("message")
                .and_then(Value::as_str)
                .or_else(|| cause.as_str())
                .filter(|why| !why.trim().is_empty()),
            _ => None,
        }
    }
}
