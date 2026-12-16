//! What an agent asks of a browser tab (`tern_protocol::preview_automation`):
//! the server's request stream and the tab's answers, what an address opens,
//! and the scripts that read the page.

use std::time::Duration;

use serde::Deserialize;
use serde_json::{Value, json};
use tern_backend::Backend;
use tern_protocol::preview_automation::{
    Action, Address, REPORT, RESPOND, ReportInput, RequestItem, RespondInput, SUBSCRIBE_REQUESTS,
    Snapshot,
};

use crate::address::{self, AddressError, Target};
use crate::servers::reachable;

/// How often a wait looks at the page again.
pub const POLL: Duration = Duration::from_millis(100);
/// How long a load may take to start. One that only moves within its page, as
/// to a `#fragment`, never does.
pub const START: Duration = Duration::from_millis(500);

/// The state of the stream on the backend's thread, of which there is none.
#[derive(Default)]
struct Requests;

/// Follows what `backend`'s server asks of the tabs, on each connection. Each
/// arrives as the [`tern_backend::Event::Feature`] of a [`RequestItem`]. A
/// server without the stream refuses it, and nothing depends on it.
pub fn follow(backend: &Backend) {
    backend.subscribe(
        SUBSCRIBE_REQUESTS,
        json!({}),
        |item: RequestItem, _: &mut Requests, events| {
            events.send(item);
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

/// What `asked` opens in a tab. `server_host` is the thread's machine when it is
/// not this one. Only web pages open: a file, another scheme or words to search
/// for are refused, though the address bar takes some of them from the user.
pub fn target(asked: &Address, server_host: Option<&str>) -> Result<Target, String> {
    if let Some(why) = asked.check() {
        return Err(why);
    }
    let url = match asked {
        Address::Url { url } => address::web(url).map_err(|error| match error {
            AddressError::Unsupported(scheme) if !scheme.is_empty() => format!(
                "The preview browser does not open {scheme}: addresses. Pass an http or https URL. To show a local file, serve its folder and pass the server's port."
            ),
            _ => format!("{url:?} is not an http or https URL."),
        })?,
        Address::EnvironmentPort { port, https, path } => {
            let scheme = if *https { "https" } else { "http" };
            let path = path.as_deref().unwrap_or_default();
            address::web(&format!("{scheme}://localhost:{port}{path}"))
                .map_err(|_| "The path does not make a URL.".to_owned())?
        }
    };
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

/// Which of the page's scripts see what a script leaves behind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum World {
    /// None: tern's own.
    Tern,
    /// All of them.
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
    Act(Action),
}

impl Ask {
    /// The body of the function that asks it, to run in [`World::Tern`].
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
            Self::Act(action) => json!({ "run": "act", "action": action }),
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
    use super::*;

    fn url(url: &str, server_host: Option<&str>) -> Result<String, String> {
        let address = Address::Url {
            url: url.to_owned(),
        };
        target(&address, server_host).map(|target| target.address())
    }

    fn port(path: &str, server_host: Option<&str>) -> Result<String, String> {
        let address = Address::EnvironmentPort {
            port: 5173,
            https: false,
            path: Some(path.to_owned()),
        };
        target(&address, server_host).map(|target| target.address())
    }

    #[test]
    fn an_agent_opens_web_pages_and_nothing_else() {
        assert_eq!(
            url("example.com/a", None),
            Ok("https://example.com/a".into())
        );
        assert_eq!(
            url("localhost:5173", None),
            Ok("http://localhost:5173/".into())
        );
        for refused in [
            "/etc/passwd",
            "~/.ssh/id_rsa",
            "file:///etc/passwd",
            "javascript:alert(1)",
            "data:text/html,hi",
            "mailto:me@example.com",
            "two words",
        ] {
            assert!(url(refused, None).is_err(), "{refused}");
        }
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
