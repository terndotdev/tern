//! `preview_act`: one tool for everything an agent does in a page, whose input
//! upstream checks by action (`PreviewAutomationActInputs`), and the files an
//! upload reads.

use std::path::{Path, PathBuf};

use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::Value;
use tern_protocol::preview_automation::{Action, Button, File, Modifier, Target};

use crate::{AgentTools, text};

const MAX_FILES: usize = 20;
/// The most an upload holds in all. It goes to the app in one message.
const MAX_BYTES: u64 = 20 * 1024 * 1024;

/// What `input` asks to do. An upload comes without its files, which
/// [`AgentTools::uploads`] reads once the caller may.
pub(super) fn action(input: &Value) -> Result<Action, String> {
    let action = text(input, "action");
    if let Some(field) = stray(action, input) {
        return Err(format!("{action} does not take {field}."));
    }
    let required = |field: &str| {
        input[field]
            .as_str()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
            .ok_or_else(|| format!("{action} needs {field}."))
    };
    let locator = match (input["locator"].as_str(), input["selector"].as_str()) {
        (Some(_), Some(_)) => {
            return Err("Provide at most one of selector or locator.".to_owned());
        }
        (Some(locator), None) => Some(locator.to_owned()),
        (None, selector) => selector.map(|selector| format!("css={selector}")),
    };
    let named = || {
        locator
            .clone()
            .ok_or_else(|| format!("{action} needs a locator."))
    };
    let target = || match (&locator, input["x"].as_f64(), input["y"].as_f64()) {
        (Some(locator), None, None) => Ok(Target::Locator {
            locator: locator.clone(),
        }),
        (None, Some(x), Some(y)) => Ok(Target::Point { x, y }),
        (None, None, None) | (Some(_), ..) => Err("Provide exactly one target.".to_owned()),
        _ => Err("Coordinates require both x and y.".to_owned()),
    };
    Ok(match action {
        "click" => Action::Click {
            target: target()?,
            button: match text(input, "button") {
                "right" => Button::Right,
                "middle" => Button::Middle,
                _ => Button::Left,
            },
            count: match input["clickCount"].as_u64() {
                None => 1,
                Some(count @ 1..=3) => count as u32,
                Some(_) => return Err("clickCount is 1 to 3.".to_owned()),
            },
        },
        "type" => {
            let clear = input["clear"] == true;
            let Some(typed) = input["text"].as_str() else {
                return Err("type needs text.".to_owned());
            };
            if typed.is_empty() && !clear {
                return Err("Pass text to type, or clear=true to empty the field.".to_owned());
            }
            Action::Type {
                locator,
                text: typed.to_owned(),
                clear,
            }
        }
        "hover" => Action::Hover { target: target()? },
        "select" => Action::Select {
            locator: named()?,
            values: strings(&input["values"]).ok_or("select needs values.")?,
        },
        "drag" => Action::Drag {
            source: required("source")?,
            target: required("target")?,
        },
        "upload" => Action::Upload {
            locator: named()?,
            files: Vec::new(),
        },
        "press" => Action::Press {
            // A space is a key.
            key: match input["key"].as_str() {
                Some(" ") => " ".to_owned(),
                _ => required("key")?,
            },
            modifiers: strings(&input["modifiers"])
                .unwrap_or_default()
                .iter()
                .filter_map(|modifier| match modifier.as_str() {
                    "Alt" => Some(Modifier::Alt),
                    "Control" => Some(Modifier::Control),
                    "Meta" => Some(Modifier::Meta),
                    "Shift" => Some(Modifier::Shift),
                    _ => None,
                })
                .collect(),
        },
        "scroll" => {
            let (x, y) = (input["deltaX"].as_f64(), input["deltaY"].as_f64());
            if x.is_none() && y.is_none() {
                return Err("Provide deltaX or deltaY.".to_owned());
            }
            Action::Scroll {
                locator,
                delta_x: x.unwrap_or_default(),
                delta_y: y.unwrap_or_default(),
            }
        }
        _ => return Err(format!("There is no action named {action:?}.")),
    })
}

/// The first field of `input` that `action` has no use for, which would
/// otherwise be ignored without a word.
fn stray<'a>(action: &str, input: &'a Value) -> Option<&'a str> {
    let takes: &[&str] = match action {
        "click" => &["locator", "selector", "x", "y", "button", "clickCount"],
        "type" => &["locator", "selector", "text", "clear"],
        "hover" => &["locator", "selector", "x", "y"],
        "select" => &["locator", "selector", "values"],
        "drag" => &["source", "target"],
        "upload" => &["locator", "selector", "paths"],
        "press" => &["key", "modifiers"],
        "scroll" => &["locator", "selector", "deltaX", "deltaY"],
        _ => return None,
    };
    input
        .as_object()?
        .iter()
        .filter(|(_, value)| !value.is_null())
        .map(|(field, _)| field.as_str())
        .find(|field| !takes.contains(field) && !["action", "tabId", "timeoutMs"].contains(field))
}

fn strings(value: &Value) -> Option<Vec<String>> {
    value
        .as_array()?
        .iter()
        .map(|value| value.as_str().map(str::to_owned))
        .collect()
}

impl AgentTools<'_> {
    /// Reads the files an upload names, for the thread `shell`. A thread
    /// without full access gives a page only what is in its own folder.
    pub(super) async fn uploads(&self, shell: &Value, input: &Value) -> Result<Vec<File>, String> {
        let paths = strings(&input["paths"]).ok_or("upload needs paths.")?;
        if paths.len() > MAX_FILES {
            return Err(format!("Upload at most {MAX_FILES} files at once."));
        }
        let within = self.thread_folder(shell).await?;
        tokio::task::spawn_blocking(move || read(&paths, within.as_deref()))
            .await
            .map_err(|error| error.to_string())?
    }

    /// The only folder an agent of the thread `shell` has this server read files
    /// from for a page, or none when it has full access.
    pub(crate) async fn thread_folder(&self, shell: &Value) -> Result<Option<PathBuf>, String> {
        if text(shell, "runtimeMode") == "full-access" {
            return Ok(None);
        }
        self.workspace(shell).await.map(Some)
    }

    /// The folder the thread `shell` works in: its worktree, else its
    /// project's folder.
    pub(crate) async fn workspace(&self, shell: &Value) -> Result<PathBuf, String> {
        let root = match shell["worktreePath"].as_str() {
            Some(root) => root.to_owned(),
            None => {
                let project = self.project(text(shell, "projectId")).await?;
                text(&project, "workspaceRoot").to_owned()
            }
        };
        Ok(PathBuf::from(root))
    }
}

/// Reads `paths`, each inside `within` when that is given, links followed.
fn read(paths: &[String], within: Option<&Path>) -> Result<Vec<File>, String> {
    use std::io::Read;

    let within = within
        .map(|folder| {
            tern_server_files::canonicalize(folder)
                .map_err(|_| "This thread's folder cannot be read.".to_owned())
        })
        .transpose()?;
    let mut left = MAX_BYTES;
    paths
        .iter()
        .map(|asked| {
            let path = Path::new(asked);
            if !path.is_absolute() {
                return Err(format!("{asked} is not an absolute path."));
            }
            let unreadable = |error: std::io::Error| format!("{asked} cannot be read: {error}");
            // Checked as it is, so neither `..` nor a link leads outside. What
            // is outside is not told apart from what does not exist.
            let outside = || {
                format!(
                    "{asked} is not in this thread's folder. A thread without full access uploads only files from there."
                )
            };
            let real = tern_server_files::canonicalize(path).map_err(|error| match within {
                Some(_) => outside(),
                None => unreadable(error),
            })?;
            if within.as_ref().is_some_and(|folder| !real.starts_with(folder)) {
                return Err(outside());
            }
            let metadata = std::fs::metadata(&real).map_err(unreadable)?;
            // A pipe or a device may never end.
            if !metadata.is_file() {
                return Err(format!("{asked} is not a file."));
            }
            let mut bytes = Vec::new();
            std::fs::File::open(&real)
                .and_then(|file| file.take(left + 1).read_to_end(&mut bytes))
                .map_err(unreadable)?;
            left = left.checked_sub(bytes.len() as u64).ok_or_else(|| {
                format!(
                    "The files hold over {} MB in all.",
                    MAX_BYTES / (1024 * 1024)
                )
            })?;
            let name = path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned();
            Ok(File {
                mime: mime(&name).to_owned(),
                name,
                data: STANDARD.encode(&bytes),
            })
        })
        .collect()
}

/// The type a browser gives a file of this name, for the kinds pages ask for.
fn mime(name: &str) -> &'static str {
    let extension = name.rsplit_once('.').map(|(_, extension)| extension);
    match extension.unwrap_or_default().to_ascii_lowercase().as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "svg" => "image/svg+xml",
        "pdf" => "application/pdf",
        "json" => "application/json",
        "zip" => "application/zip",
        "csv" => "text/csv",
        "txt" => "text/plain",
        "md" => "text/markdown",
        "html" | "htm" => "text/html",
        "mp4" => "video/mp4",
        "mov" => "video/quicktime",
        "mp3" => "audio/mpeg",
        "wav" => "audio/wav",
        _ => "",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn an_action_takes_only_what_is_its_own() {
        let refused = |input: Value| action(&input).unwrap_err();
        assert_eq!(
            refused(json!({ "action": "click", "locator": "text=Save", "text": "x" })),
            "click does not take text."
        );
        assert_eq!(
            refused(json!({ "action": "click", "locator": "text=Save", "x": 1, "y": 2 })),
            "Provide exactly one target."
        );
        assert_eq!(
            refused(json!({ "action": "hover", "x": 1 })),
            "Coordinates require both x and y."
        );
        assert_eq!(
            refused(json!({ "action": "click", "x": 1, "y": 2, "clickCount": 4 })),
            "clickCount is 1 to 3."
        );
        assert_eq!(
            refused(json!({ "action": "type", "text": "" })),
            "Pass text to type, or clear=true to empty the field."
        );
        assert_eq!(
            refused(json!({ "action": "upload", "paths": [] })),
            "upload needs a locator."
        );
    }

    #[test]
    fn a_limited_thread_uploads_only_from_its_folder() {
        let base = tempfile::tempdir().unwrap();
        let folder = base.path().join("project");
        std::fs::create_dir(&folder).unwrap();
        std::fs::write(folder.join("cat.png"), b"cat").unwrap();
        let secret = base.path().join("secret.txt");
        std::fs::write(&secret, b"secret").unwrap();
        let path = |path: &Path| vec![path.to_string_lossy().into_owned()];
        let limited = |path: Vec<String>| read(&path, Some(&folder));

        let files = limited(path(&folder.join("cat.png"))).unwrap();
        assert_eq!(files[0].name, "cat.png");
        assert_eq!(files[0].mime, "image/png");
        assert_eq!(files[0].data, STANDARD.encode(b"cat"));

        assert!(limited(path(&secret)).is_err());
        assert!(limited(path(&folder.join("../secret.txt"))).is_err());
        tern_server_paths::testing::link(base.path(), &folder.join("out")).unwrap();
        assert!(limited(path(&folder.join("out/secret.txt"))).is_err());
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&secret, folder.join("link.txt")).unwrap();
            assert!(limited(path(&folder.join("link.txt"))).is_err());
        }
        assert!(read(&path(&secret), None).is_ok());
        assert!(read(&path(&folder), None).is_err());
        assert!(read(&["cat.png".to_owned()], None).is_err());
    }
}
