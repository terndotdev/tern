//! What an agent asks of a browser tab (`tern_protocol::preview_automation`):
//! the server's request stream and the tab's answers, what an address opens,
//! and the scripts that read the page.

use std::path::Path;
use std::time::Duration;

use serde::Deserialize;
use serde_json::{Value, json};
use tern_backend::{Backend, Sink};
use tern_core::RpcError;
use tern_protocol::preview_automation::{
    Action, Address, REPORT, RESPOND, ReportInput, RequestItem, RespondInput, SUBSCRIBE_REQUESTS,
    Snapshot,
};

use crate::address::{self, AddressError, Place, Target};
use crate::servers::reachable;

/// How often a wait looks at the page again.
pub const POLL: Duration = Duration::from_millis(100);
/// How long a load may take to start. One that only moves within its page, as
/// to a `#fragment`, never does.
pub const START: Duration = Duration::from_millis(500);

/// The state of the stream on the backend's thread, of which there is none.
#[derive(Default)]
struct Requests;

/// Follows what `backend`'s server asks of the tabs, on each connection, and
/// sends it to `events`. A server without the stream refuses it, and nothing
/// depends on it.
pub fn follow(backend: &Backend, events: Sink<RequestItem>) {
    backend.subscribe(
        SUBSCRIBE_REQUESTS,
        json!({}),
        move |item: RequestItem, _: &mut Requests| {
            let _ = events.send(item);
        },
    );
}

/// Tells the server which tabs there are. One that does not take it still
/// sends this app requests, only with less to choose an app by.
pub fn report(backend: &Backend, report: ReportInput) -> impl Future<Output = ()> + use<> {
    let answer = backend.call::<_, Value>(REPORT, report);
    async move {
        let _ = answer.await;
    }
}

/// Answers `request_id` with what the tab did, or why it did not. An answer the
/// server does not take, as after it gave up waiting, has already been told to
/// the agent as a failure.
pub fn respond(
    backend: &Backend,
    request_id: String,
    outcome: Result<Value, String>,
) -> impl Future<Output = ()> + use<> {
    let (result, error) = match outcome {
        Ok(result) => (Some(result), None),
        Err(error) => (None, Some(error)),
    };
    let answer = backend.call::<_, Value>(
        RESPOND,
        RespondInput {
            request_id,
            result,
            error,
        },
    );
    async move {
        let _ = answer.await;
    }
}

/// Where the thread an agent asks for runs, which decides what its tab opens.
#[derive(Debug, Clone, Copy, Default)]
pub struct Reach<'a> {
    /// The thread's machine when it is not this one.
    pub server_host: Option<&'a str>,
    /// The thread's folder, and whether its server runs on this machine.
    pub place: Place<'a>,
    /// Where the thread's server serves the file asked for, when that server
    /// runs on another computer and [`served`] says so.
    pub served: Option<&'a str>,
}

/// The file `asked` names on the computer of a thread's server that is not
/// this one, by its path there. The tab cannot read it, so the app asks that
/// server for a URL (`CreateAssetUrlInput::workspace_file`) and passes what
/// it [`served`] in [`Reach::served`].
pub fn file_elsewhere(asked: &Address, place: Place<'_>) -> Option<String> {
    match asked {
        Address::Url { url } if !place.this_mac && asked.check().is_none() => {
            address::path_elsewhere(url)
        }
        _ => None,
    }
}

/// What a server refuses about a file it could have served, as upstream's
/// `AssetAccessError` names it.
const FILE_REFUSALS: [&str; 7] = [
    "AssetWorkspaceContextNotFoundError",
    "AssetWorkspaceRootNormalizationError",
    "AssetWorkspaceResolutionError",
    "AssetWorkspacePathValidationError",
    "AssetWorkspaceAssetNotFoundError",
    "AssetWorkspaceAssetInspectionError",
    "AssetPreviewTypeValidationError",
];

/// Where a thread's server serves its file at `path`, by its `answer`. Nothing
/// from a server that serves no such files, such as an older one, or not to
/// this app: the agent is told [`FILE_ELSEWHERE`]. A file the server refuses is
/// an error that says why.
pub fn served(path: &str, answer: Result<String, RpcError>) -> Result<Option<String>, String> {
    let refusal = match answer {
        Ok(url) => return Ok(Some(url)),
        Err(RpcError::Failed(refusal)) => refusal,
        // How a server ends a request it cannot read.
        Err(RpcError::Defect(_)) => return Ok(None),
        Err(error) => {
            return Err(format!(
                "This thread's server did not say where it serves {path}: {error}. Try again."
            ));
        }
    };
    if !FILE_REFUSALS.iter().any(|tag| refusal["_tag"] == *tag) {
        return Ok(None);
    }
    Err(match refusal["message"].as_str() {
        Some(why) if !why.trim().is_empty() => why.to_owned(),
        // Upstream's server says no more than the kind of refusal.
        _ => format!(
            "This thread's server does not open {path}. Pass the absolute path of an HTML file inside this thread's folder, on the computer the server runs on."
        ),
    })
}

/// Why an agent's file does not open when the thread's server runs on another
/// computer and does not serve it: the tab is on this one, and the file is not.
pub const FILE_ELSEWHERE: &str = "This thread's server runs on another computer, so the file is there, not on the user's computer where the browser tab is. Show the page in the conversation instead: pass its path or its HTML to html_preview, then call html_render. If a dev server on that computer already serves the page, pass its port as target.kind environment-port.";

/// What `asked` opens in a tab for a thread that runs where `reach` says. A web
/// page opens, and so does a file inside the thread's folder, which reads that
/// folder and nothing beside it: from this machine while the server runs here,
/// else from where that server serves it. Another scheme or words to search for
/// are refused, though the address bar takes some of them from the user.
pub fn target(asked: &Address, reach: Reach<'_>) -> Result<Target, String> {
    if let Some(why) = asked.check() {
        return Err(why);
    }
    let url = match asked {
        Address::Url { url } => {
            if file_elsewhere(asked, reach.place).is_some() {
                return match reach.served {
                    Some(url) => Ok(Target::Web(url.to_owned())),
                    None => Err(FILE_ELSEWHERE.to_owned()),
                };
            }
            if let Some(path) = address::file_path(url) {
                return thread_file(&path, reach.place);
            }
            address::web(url).map_err(|error| match error {
                AddressError::Unsupported(scheme) if scheme == "file" => format!(
                    "{url:?} is not a file on this computer. Pass the file's absolute path or a file:/// URL."
                ),
                AddressError::Unsupported(scheme) if !scheme.is_empty() => format!(
                    "The preview browser does not open {scheme}: addresses. Pass an http or https URL, or an HTML file's absolute path."
                ),
                _ if url.starts_with(['.', '~', '\\']) => format!(
                    "{url:?} is not an absolute path. Pass the HTML file's absolute path, inside this thread's folder."
                ),
                _ => format!(
                    "{url:?} is not an http or https URL, or an absolute path to a file."
                ),
            })?
        }
        Address::EnvironmentPort { port, https, path } => {
            let scheme = if *https { "https" } else { "http" };
            let path = path.as_deref().unwrap_or_default();
            address::web(&format!("{scheme}://localhost:{port}{path}"))
                .map_err(|_| "The path does not make a URL.".to_owned())?
        }
    };
    let server_host = reach.server_host;
    let reached = reachable(&url, server_host);
    // `localhost` would be the user's own machine, with another server on the
    // port or none.
    let far = server_host.is_some_and(|host| !address::is_loopback_url(&format!("http://{host}")));
    if far && address::is_loopback_url(&reached) {
        return Err(
            "This thread's machine is not on the user's private network, so its ports cannot be opened in their browser. Tell the user, or pass an address they can reach."
                .to_owned(),
        );
    }
    Ok(Target::Web(reached))
}

/// The file at `path` as the address bar opens it, for an agent of the thread
/// in `place`: only one inside the thread's folder, whose files its page may
/// read. The address bar lets the user open a file anywhere, reading its own
/// folder; an agent's page reads no more than the thread's files.
fn thread_file(path: &Path, place: Place<'_>) -> Result<Target, String> {
    let target = address::open_file(path, place).map_err(|error| match error {
        AddressError::FilesElsewhere => FILE_ELSEWHERE.to_owned(),
        AddressError::UnsupportedLocalPath => "Windows previews only open files on local drives. Pass a local drive path inside the thread’s folder.".to_owned(),
        AddressError::Folder(folder) => format!(
            "{} is a folder. Pass the HTML file in it, such as {}.",
            folder.display(),
            folder.join("index.html").display()
        ),
        AddressError::Missing(path) => format!(
            "{} does not exist, or tern may not read it. Pass the absolute path of an HTML file inside this thread's folder.",
            path.display()
        ),
        AddressError::Empty | AddressError::Unsupported(_) => format!(
            "{} is not a file tern can open. Pass the absolute path of an HTML file inside this thread's folder.",
            path.display()
        ),
    })?;
    let folder = place
        .folder
        .and_then(|folder| address::canonical_preview_path(folder).ok());
    match (&target, folder) {
        // `open_file` lets the page read the thread's folder only when the
        // file is inside it.
        (Target::File { root, .. }, Some(folder)) if *root == folder => Ok(target),
        (Target::File { path, .. }, Some(folder)) => Err(format!(
            "{} is outside this thread's folder, {}. The preview browser opens an agent's file only inside that folder, where its page may read the files beside it. Copy the page into the folder, or ask the user to open it from the address bar.",
            path.display(),
            folder.display()
        )),
        _ => Err(
            "This thread has no folder on this computer, so the preview browser opens no file for it. Show the page in the conversation instead: pass its path or its HTML to html_preview, then call html_render."
                .to_owned(),
        ),
    }
}

/// Which of the page's scripts see what a script leaves behind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum World {
    /// None: tern's own, which only reads the page or moves it where the user
    /// had it.
    Tern,
    /// None, and what the script does reaches the page as a pointer or a wheel
    /// would, which is no press: an agent's hover or scroll.
    Touch,
    /// None, and what the script does counts as a person's press, without which
    /// a page opens no window: an agent's click or key.
    Press,
    /// All of them. What it does is no press.
    Page,
}

/// Something tern reads from the page.
#[derive(Debug, Clone, PartialEq)]
pub enum Ask {
    /// Answers a [`PageState`].
    State,
    /// Answers a [`Page`], and names its elements for locators to come.
    Snapshot,
    /// Answers whether all of them hold.
    Matches {
        locator: Option<String>,
        text: Option<String>,
        url_includes: Option<String>,
    },
    /// Does it, once the page can take it. Answers an [`Acted`].
    Act {
        action: Action,
        /// The page is in a window that a page opened, where an agent types no
        /// password.
        in_window: bool,
    },
}

impl Ask {
    /// Where it runs. Moving the pointer or the wheel is no press.
    pub fn world(&self) -> World {
        match self {
            Self::Act {
                action: Action::Hover { .. } | Action::Scroll { .. },
                ..
            } => World::Touch,
            Self::Act { .. } => World::Press,
            Self::State | Self::Snapshot | Self::Matches { .. } => World::Tern,
        }
    }

    /// The body of the function that asks it, to run in [`Self::world`].
    pub fn script(&self) -> String {
        let request = match self {
            Self::State => json!({ "run": "state" }),
            Self::Snapshot => json!({ "run": "snapshot" }),
            Self::Matches {
                locator,
                text,
                url_includes,
            } => json!({
                "run": "matches", "locator": locator, "text": text, "urlIncludes": url_includes,
            }),
            Self::Act { action, in_window } => {
                json!({ "run": "act", "action": action, "inWindow": in_window })
            }
        };
        // JSON is a JavaScript expression, so nothing an agent passes is code.
        format!("const request = {request};\n{SCRIPT}")
    }
}

const SCRIPT: &str = include_str!("automation/page.js");

/// What the page answered to an [`Ask`].
pub fn parse<T: for<'de> Deserialize<'de>>(answer: &str) -> Result<T, String> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    enum Answer<T> {
        Ok(T),
        Error(String),
    }
    match serde_json::from_str(answer) {
        Ok(Answer::Ok(value)) => Ok(value),
        Ok(Answer::Error(why)) => Err(why),
        Err(_) => Err("The page's answer could not be read.".to_owned()),
    }
}

/// How an [`Ask::Act`] went.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Acted {
    Done {
        /// What is selected now, after a select.
        #[serde(default)]
        selected: Option<Vec<String>>,
    },
    /// Nothing yet, and why.
    Wait(String),
}

/// The most a script's value may hold, in bytes of JSON.
pub const MAX_VALUE: usize = 64 * 1024;

/// The body of a function that runs an agent's `expression` in
/// [`World::Page`], for [`parse_value`] to read. It runs as a script, whose
/// last statement is its value, or as one expression when `as_expression`, for
/// a page whose own policy forbids the first.
pub fn evaluation(expression: &str, await_promise: bool, as_expression: bool) -> String {
    let run = if as_expression {
        format!("async () => (\n{expression}\n)")
    } else {
        format!("() => (0, eval)({})", json!(expression))
    };
    let guard = if as_expression {
        ""
    } else {
        "try { (0, eval)('0'); } catch { return '{\"blocked\":true}'; }"
    };
    // Only a promise the agent does not wait for stays one.
    let wait = if await_promise || as_expression {
        "await "
    } else {
        ""
    };
    format!(
        r#"{guard}
const run = {run};
try {{
  const json = JSON.stringify({wait}run()) ?? "null";
  if (new TextEncoder().encode(json).length > {MAX_VALUE}) {{
    return JSON.stringify({{ error: "The value is over 64 KB. Return less of it." }});
  }}
  return `{{"ok":${{json}}}}`;
}} catch (error) {{
  return JSON.stringify({{ error: `The script failed: ${{error}}` }});
}}"#
    )
}

/// The value an [`evaluation`] came to, or none when the page forbids scripts
/// made from text.
pub fn parse_value(answer: &str) -> Result<Option<Value>, String> {
    if answer == r#"{"blocked":true}"# {
        return Ok(None);
    }
    parse(answer).map(Some)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub struct PageState {
    /// Its document is parsed.
    pub ready: bool,
    /// Its viewport in CSS pixels.
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Page {
    url: String,
    title: String,
    loading: bool,
    visible_text: String,
    accessibility_tree: String,
    omitted: Vec<String>,
}

impl Page {
    pub fn into_snapshot(self) -> Snapshot {
        Snapshot {
            // The app names the tab, and adds the picture.
            tab_id: String::new(),
            url: self.url,
            title: self.title,
            loading: self.loading,
            visible_text: self.visible_text,
            accessibility_tree: self.accessibility_tree,
            omitted: self.omitted,
            screenshot: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    fn url(url: &str, server_host: Option<&str>) -> Result<String, String> {
        let address = Address::Url {
            url: url.to_owned(),
        };
        let reach = Reach {
            server_host,
            ..Reach::default()
        };
        target(&address, reach).map(|target| target.address())
    }

    fn port(path: &str, server_host: Option<&str>) -> Result<String, String> {
        let address = Address::EnvironmentPort {
            port: 5173,
            https: false,
            path: Some(path.to_owned()),
        };
        let reach = Reach {
            server_host,
            ..Reach::default()
        };
        target(&address, reach).map(|target| target.address())
    }

    /// What an agent of a thread in `folder` opens for `url`, with what its
    /// page may read.
    fn file(url: &str, folder: &Path, this_mac: bool) -> Result<(PathBuf, PathBuf), String> {
        let address = Address::Url {
            url: url.to_owned(),
        };
        let place = Place {
            folder: Some(folder),
            this_mac,
        };
        let reach = Reach {
            server_host: None,
            place,
            served: None,
        };
        match target(&address, reach)? {
            Target::File { path, root } => Ok((path, root)),
            Target::Web(url) => panic!("{url} opened as a web page"),
        }
    }

    /// A thread's folder with a page and its stylesheet, and a page beside it.
    struct Site {
        _dir: tempfile::TempDir,
        folder: PathBuf,
        page: PathBuf,
        outside: PathBuf,
    }

    fn site() -> Site {
        let dir = tempfile::tempdir().unwrap();
        let base = std::fs::canonicalize(dir.path()).unwrap();
        let folder = base.join("my project");
        std::fs::create_dir_all(folder.join("site/css")).unwrap();
        let page = folder.join("site/index.html");
        std::fs::write(&page, "<link rel=stylesheet href=css/a.css>").unwrap();
        std::fs::write(folder.join("site/css/a.css"), "p {}").unwrap();
        let outside = base.join("private.html");
        std::fs::write(&outside, "secret").unwrap();
        Site {
            _dir: dir,
            folder,
            page,
            outside,
        }
    }

    #[test]
    fn an_agent_opens_web_pages_and_files_and_nothing_else() {
        assert_eq!(
            url("example.com/a", None),
            Ok("https://example.com/a".into())
        );
        assert_eq!(
            url("localhost:5173", None),
            Ok("http://localhost:5173/".into())
        );
        for refused in [
            "javascript:alert(1)",
            "data:text/html,hi",
            "mailto:me@example.com",
            "file://server/share/index.html",
            "./index.html",
            "two words",
        ] {
            assert!(url(refused, None).is_err(), "{refused}");
        }
        // A file opens only inside the thread's folder, which these are not.
        for refused in ["/etc/passwd", "file:///etc/passwd"] {
            let why = url(refused, None).unwrap_err();
            assert!(!why.contains("serve its folder"), "{why}");
        }
    }

    #[test]
    fn an_agents_file_reads_the_threads_folder() {
        let site = site();
        let inside = (site.page.clone(), site.folder.clone());
        let path = site.page.to_string_lossy().into_owned();
        assert_eq!(file(&path, &site.folder, true), Ok(inside.clone()));
        // A `file://` URL names it too, its spaces percent-encoded.
        let link = url::Url::from_file_path(&site.page).unwrap().to_string();
        assert!(link.contains("my%20project"), "{link}");
        assert_eq!(file(&link, &site.folder, true), Ok(inside.clone()));
        // `..` that comes back into the folder is the same file.
        let around = site.folder.join("site/css/../index.html");
        assert_eq!(
            file(&around.to_string_lossy(), &site.folder, true),
            Ok(inside)
        );
    }

    #[test]
    fn an_agents_file_outside_the_threads_folder_is_refused() {
        let site = site();
        let folder = site.folder.display().to_string();
        let outside = |path: &Path| file(&path.to_string_lossy(), &site.folder, true);

        let why = outside(&site.outside).unwrap_err();
        assert!(why.contains("outside this thread's folder"), "{why}");
        assert!(why.contains(&folder), "{why}");
        // `..` that leaves the folder.
        let up = site.folder.join("site/../../private.html");
        assert!(outside(&up).unwrap_err().contains(&folder));
        // A link inside the folder to the one around it, and to a file outside.
        let around = site.folder.join("site/around");
        crate::testing::link_folder(site.outside.parent().unwrap(), &around).unwrap();
        assert!(
            outside(&around.join("private.html"))
                .unwrap_err()
                .contains(&folder)
        );
        #[cfg(unix)]
        {
            let link = site.folder.join("site/leak.html");
            std::os::unix::fs::symlink(&site.outside, &link).unwrap();
            assert!(outside(&link).unwrap_err().contains(&folder));
        }
        // The folder itself is no page.
        let why = outside(&site.folder).unwrap_err();
        assert!(why.contains("is a folder"), "{why}");
        let why = outside(&site.folder.join("nope.html")).unwrap_err();
        assert!(why.contains("does not exist"), "{why}");
    }

    /// What an agent opens for `url` when its thread's server, on another
    /// computer, gives `answer` for the file.
    fn elsewhere(url: &str, answer: Result<String, RpcError>) -> Result<String, String> {
        let address = Address::Url {
            url: url.to_owned(),
        };
        let place = Place::default();
        let served = match file_elsewhere(&address, place) {
            Some(path) => served(&path, answer)?,
            None => panic!("{url} is not asked of the server"),
        };
        let reach = Reach {
            server_host: Some("192.168.0.9"),
            place,
            served: served.as_deref(),
        };
        target(&address, reach).map(|target| match target {
            Target::Web(url) => url,
            Target::File { path, .. } => panic!("{} opened from this one", path.display()),
        })
    }

    #[test]
    fn an_agents_file_on_another_computer_opens_where_its_server_serves_it() {
        let served = "http://192.168.0.9:3773/api/assets/signed/site/index.html";
        for file in [
            "/home/me/project/site/index.html",
            "file:///home/me/my%20project/site/index.html",
            "file:///C:/project/site/index.html",
        ] {
            assert_eq!(elsewhere(file, Ok(served.into())), Ok(served.into()));
        }
        // A web page is not that server's to serve, nor is a file here.
        let asks = |url: &str, this_mac| {
            let address = Address::Url {
                url: url.to_owned(),
            };
            let place = Place {
                folder: None,
                this_mac,
            };
            file_elsewhere(&address, place).is_some()
        };
        assert!(!asks("https://example.com/index.html", false));
        assert!(!asks("/home/me/project/index.html", true));
    }

    #[test]
    fn a_server_that_serves_no_files_leaves_the_agent_another_way() {
        let file = "/home/me/project/site/index.html";
        let older = json!({
            "_tag": "AssetWorkspaceContextResolutionError",
            "cause": "tern-server does not serve workspace-file assets yet.",
        });
        let not_allowed = json!({
            "_tag": "EnvironmentAuthorizationError",
            "message": "The authenticated token is missing required scope: filesystem:read.",
        });
        for answer in [
            RpcError::Failed(older),
            RpcError::Failed(not_allowed),
            RpcError::Defect(json!("assets.createUrl payload does not match its schema")),
        ] {
            assert_eq!(elsewhere(file, Err(answer)), Err(FILE_ELSEWHERE.into()));
        }
    }

    #[test]
    fn a_file_its_server_refuses_is_refused_with_why() {
        let file = "/home/me/private.html";
        let refused = |message: Value| {
            let error = json!({ "_tag": "AssetWorkspacePathValidationError", "message": message });
            elsewhere(file, Err(RpcError::Failed(error))).unwrap_err()
        };
        assert_eq!(refused("It is outside.".into()), "It is outside.");
        let why = refused(Value::Null);
        assert!(why.contains(file) && why != FILE_ELSEWHERE, "{why}");
        let lost = elsewhere(file, Err(RpcError::Closed("gone".into()))).unwrap_err();
        assert!(lost.contains("Try again"), "{lost}");
    }

    #[test]
    fn an_agents_file_is_named_by_its_path_or_its_link() {
        let site = site();
        let inside = (site.page.clone(), site.folder.clone());
        // On Windows `C:\...`, as it writes a path, and `file:///C:/...`.
        let path = site.page.to_string_lossy().into_owned();
        assert_eq!(file(&path, &site.folder, true), Ok(inside.clone()));
        let link = url::Url::from_file_path(&site.page).unwrap().to_string();
        assert_eq!(file(&link, &site.folder, true), Ok(inside));
    }

    #[test]
    fn a_port_is_the_threads_machine_and_never_the_users() {
        assert_eq!(
            port("/a?b#c", None),
            Ok("http://localhost:5173/a?b#c".into())
        );
        assert_eq!(
            port("", Some("192.168.0.9")),
            Ok("http://192.168.0.9:5173/".into())
        );
        assert!(port("", Some("example.com")).is_err());
        assert!(url("http://localhost:3000", Some("example.com")).is_err());
        assert!(url("https://example.com", Some("example.com")).is_ok());
        // A server reached through a tunnel on this machine.
        assert!(port("", Some("127.0.0.1")).is_ok());
    }

    #[test]
    fn what_an_agent_passes_is_data_to_the_page() {
        let script = Ask::Matches {
            locator: Some("\"; alert(1); \"".to_owned()),
            text: None,
            url_includes: None,
        }
        .script();
        assert!(
            script.contains(r#""locator":"\"; alert(1); \"""#),
            "{script}"
        );
    }

    #[test]
    fn only_a_click_or_a_key_of_an_agent_counts_as_a_press() {
        let world = |action| {
            let in_window = false;
            Ask::Act { action, in_window }.world()
        };
        let (key, modifiers) = ("Enter".into(), Vec::new());
        assert_eq!(world(Action::Press { key, modifiers }), World::Press);
        // A page must not get a window because an agent looked at it.
        let scroll = Action::Scroll {
            locator: None,
            delta_x: 0.,
            delta_y: 10.,
        };
        assert_eq!(world(scroll), World::Touch);
    }

    #[test]
    fn a_page_that_forbids_scripts_from_text_is_told_apart_from_a_value() {
        assert_eq!(parse_value(r#"{"blocked":true}"#), Ok(None));
        assert_eq!(parse_value(r#"{"ok":null}"#), Ok(Some(Value::Null)));
        assert_eq!(
            parse_value(r#"{"ok":{"blocked":true}}"#),
            Ok(Some(json!({ "blocked": true })))
        );
        assert_eq!(parse_value(r#"{"error":"no"}"#), Err("no".to_owned()));
    }

    #[test]
    fn a_page_that_refuses_is_a_failure() {
        assert_eq!(parse::<bool>(r#"{"ok":true}"#), Ok(true));
        assert_eq!(
            parse::<bool>(r#"{"error":"no such element"}"#),
            Err("no such element".to_owned())
        );
        assert!(parse::<bool>("").is_err());
    }
}
