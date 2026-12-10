//! Where the browser comes back to after ChatGPT's sign-in page: a server on `127.0.0.1` that
//! takes one answer for the active sign-in (`CodexChatGptAuth.ts` and `codexCallbackUrl`), and
//! the page it shows (`CodexAuthCallbackPage.ts`, with tern's name).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinSet;
use url::Url;

/// The callback's address before the server has a port, which requests are read against.
const CALLBACK_BASE: &str = "http://127.0.0.1/auth/callback";
/// The longest callback address a sign-in accepts.
const MAX_CALLBACK_LENGTH: usize = 16_384;
/// The most of a request the server reads.
const MAX_REQUEST: usize = 32 * 1024;
/// How long the browser has to send its request once connected.
const READ_TIMEOUT: Duration = Duration::from_secs(10);
/// How long the page's write may take once the sign-in ended.
const WRITE_TIMEOUT: Duration = Duration::from_secs(5);

/// A URL as an address bar shows it, which can hide its `http://` (`pastedUrl`).
fn pasted(value: &str, scheme: &str) -> Option<Url> {
    let pasted = value.trim();
    let has_scheme = pasted.split_once("://").is_some_and(|(scheme, _)| {
        scheme.starts_with(|c: char| c.is_ascii_alphabetic())
            && scheme
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-'))
    });
    if has_scheme {
        Url::parse(pasted).ok()
    } else {
        Url::parse(&format!("{scheme}://{pasted}")).ok()
    }
}

fn values(url: &Url, key: &str) -> Vec<String> {
    url.query_pairs()
        .filter(|(name, _)| name == key)
        .map(|(_, value)| value.into_owned())
        .collect()
}

/// `codexCallbackUrl`: `value` if it answers the sign-in sent to `redirect_uri` with `state`: the
/// redirect's own origin and path, one matching state, one code or one error, and at most one
/// ChatGPT app client.
pub fn callback_url(value: &str, redirect_uri: &str, state: &str) -> Option<Url> {
    let expected = Url::parse(redirect_uri).ok()?;
    let callback = pasted(value, expected.scheme())?;
    let states = values(&callback, "state");
    let codes = values(&callback, "code");
    let errors = values(&callback, "error");
    let answered = (codes.len() == 1 && !codes[0].is_empty() && errors.is_empty())
        || (errors.len() == 1 && !errors[0].is_empty() && codes.is_empty());
    if value.len() > MAX_CALLBACK_LENGTH
        || callback.origin() != expected.origin()
        || callback.path() != expected.path()
        || !callback.username().is_empty()
        || callback.password().is_some()
        || callback.fragment().is_some()
        || states.len() != 1
        || states[0] != state
        || !answered
    {
        return None;
    }
    let clients = values(&callback, "client_id");
    if clients.len() > 1 || clients.first().is_some_and(|client| !is_app_client(client)) {
        return None;
    }
    Some(callback)
}

/// `^oaiapp_[\w-]+$`: a ChatGPT app's client id.
pub(super) fn is_app_client(client: &str) -> bool {
    client.strip_prefix("oaiapp_").is_some_and(|rest| {
        !rest.is_empty()
            && rest
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    })
}

/// The answer the browser brought back, and the way to show it the page once the sign-in ended.
pub struct Callback {
    pub url: Url,
    page: oneshot::Sender<(String, oneshot::Sender<()>)>,
}

impl Callback {
    /// Shows the browser `page` and waits, for a few seconds at most, until it is written.
    pub async fn respond(self, page: String) {
        let (written, done) = oneshot::channel();
        if self.page.send((page, written)).is_ok() {
            let _ = tokio::time::timeout(WRITE_TIMEOUT, done).await;
        }
    }
}

/// The loopback server of one sign-in. Dropping it closes it and every connection it holds.
pub struct CallbackServer {
    pub port: u16,
    callbacks: mpsc::Receiver<Callback>,
    task: tokio::task::AbortHandle,
}

impl Drop for CallbackServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl CallbackServer {
    /// Listens on `127.0.0.1` for the answer to the sign-in with `state`.
    pub async fn start(state: String) -> std::io::Result<Self> {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
        let port = listener.local_addr()?.port();
        let (sender, callbacks) = mpsc::channel(1);
        let task = tokio::spawn(serve(listener, Arc::new(state), sender)).abort_handle();
        Ok(Self {
            port,
            callbacks,
            task,
        })
    }

    /// The first answer that belongs to the sign-in.
    pub async fn next(&mut self) -> Option<Callback> {
        self.callbacks.recv().await
    }
}

async fn serve(listener: TcpListener, state: Arc<String>, sender: mpsc::Sender<Callback>) {
    let used = Arc::new(AtomicBool::new(false));
    // Dropped with this task, which aborts every connection still open.
    let mut connections = JoinSet::new();
    loop {
        tokio::select! {
            accepted = listener.accept() => {
                let Ok((stream, _)) = accepted else { continue };
                connections.spawn(answer(stream, state.clone(), used.clone(), sender.clone()));
            }
            Some(_) = connections.join_next(), if !connections.is_empty() => {}
        }
    }
}

/// The request line's method and target, once the head has arrived.
async fn read_request(stream: &mut TcpStream) -> Option<(String, String)> {
    let mut head = Vec::new();
    let mut buffer = [0_u8; 4096];
    while !head.windows(4).any(|window| window == b"\r\n\r\n") {
        if head.len() > MAX_REQUEST {
            return None;
        }
        let read = stream.read(&mut buffer).await.ok()?;
        if read == 0 {
            break;
        }
        head.extend_from_slice(&buffer[..read]);
    }
    let text = String::from_utf8_lossy(&head);
    let mut line = text.lines().next()?.split(' ');
    Some((line.next()?.to_owned(), line.next()?.to_owned()))
}

async fn write(stream: &mut TcpStream, status: &str, headers: &[(&str, String)], body: &str) {
    let mut response = format!(
        "HTTP/1.1 {status}\r\ncontent-length: {}\r\nconnection: close\r\n",
        body.len()
    );
    for (name, value) in headers {
        response.push_str(&format!("{name}: {value}\r\n"));
    }
    response.push_str("\r\n");
    response.push_str(body);
    let _ = stream.write_all(response.as_bytes()).await;
    let _ = stream.shutdown().await;
}

async fn answer(
    mut stream: TcpStream,
    state: Arc<String>,
    used: Arc<AtomicBool>,
    sender: mpsc::Sender<Callback>,
) {
    let Ok(Some((method, target))) =
        tokio::time::timeout(READ_TIMEOUT, read_request(&mut stream)).await
    else {
        return;
    };
    let url = Url::parse(CALLBACK_BASE)
        .and_then(|base| base.join(&target))
        .ok()
        .filter(|url| method == "GET" && url.path() == "/auth/callback");
    let Some(url) = url else {
        write(&mut stream, "404 Not Found", &[], "").await;
        return;
    };
    if used.load(Ordering::Acquire) {
        write(&mut stream, "410 Gone", &[], "Sign-in is no longer active.").await;
        return;
    }
    // A stray request is turned away without ending the sign-in, so the real redirect lands.
    let Some(returned) = callback_url(url.as_str(), CALLBACK_BASE, &state) else {
        write(
            &mut stream,
            "400 Bad Request",
            &[],
            "This response does not belong to the active sign-in.",
        )
        .await;
        return;
    };
    if used.swap(true, Ordering::AcqRel) {
        write(&mut stream, "410 Gone", &[], "Sign-in is no longer active.").await;
        return;
    }
    let (page, shown) = oneshot::channel();
    if sender
        .send(Callback {
            url: returned,
            page,
        })
        .await
        .is_err()
    {
        return;
    }
    let Ok((page, written)) = shown.await else {
        return;
    };
    let nonce = page_nonce(&page);
    let headers = [
        ("content-type", "text/html; charset=utf-8".to_owned()),
        ("cache-control", "no-store".to_owned()),
        ("referrer-policy", "no-referrer".to_owned()),
        (
            "content-security-policy",
            format!(
                "default-src 'none'; style-src 'unsafe-inline'; script-src 'nonce-{nonce}'; base-uri 'none'; frame-ancestors 'none'"
            ),
        ),
        ("x-content-type-options", "nosniff".to_owned()),
    ];
    write(&mut stream, "200 OK", &headers, &page).await;
    let _ = written.send(());
}

/// The script nonce the page carries, which its policy allows.
fn page_nonce(page: &str) -> &str {
    page.split_once("<script nonce=\"")
        .and_then(|(_, rest)| rest.split_once('"'))
        .map_or("", |(nonce, _)| nonce)
}

fn escape(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

/// The page the browser shows once the sign-in ended (`codexAuthCallbackPage`). tern sends no
/// return address, so the page asks the person to go back to tern.
pub fn page(success: bool, nonce: &str) -> String {
    let title = if success {
        "You're signed in"
    } else {
        "Sign-in couldn't finish"
    };
    let description = if success {
        "Return to tern to continue. You can close this tab."
    } else {
        "Return to tern and try signing in again."
    };
    let (status_light, color_light, status_dark, color_dark) = if success {
        ("#ecfdf5", "#059669", "#064e3b", "#34d399")
    } else {
        ("#fef2f2", "#dc2626", "#450a0a", "#f87171")
    };
    let mark = if success {
        r#"<path d="m5 12 4 4L19 6"/>"#
    } else {
        r#"<path d="m6 6 12 12M6 18 18 6"/>"#
    };
    let title = escape(title);
    let nonce = escape(nonce);
    format!(
        r##"<!doctype html>
<html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1">
<meta name="color-scheme" content="light dark"><title>{title} · tern</title>
<style>
:root{{font-family:ui-sans-serif,system-ui,-apple-system,BlinkMacSystemFont,"Segoe UI",sans-serif;color:#18181b;background:#fafafa;color-scheme:light dark}}
*{{box-sizing:border-box}}body{{margin:0;min-height:100svh;display:grid;place-items:center;padding:24px}}
main{{width:100%;max-width:440px;background:#fff;border:1px solid #e4e4e7;border-radius:20px;padding:32px;box-shadow:0 12px 40px #00000008}}
.brand{{font-size:18px;letter-spacing:-.5px;margin-bottom:36px;color:#18181b;font-weight:600}}
.status{{width:40px;height:40px;border-radius:50%;display:grid;place-items:center;background:{status_light};color:{color_light};margin-bottom:20px}}
h1{{font-size:24px;font-weight:600;letter-spacing:-.7px;line-height:1.25;margin:0 0 12px}}p{{font-size:15px;line-height:1.6;color:#71717a;margin:0}}
@media(prefers-color-scheme:dark){{:root{{color:#fafafa;background:#09090b}}main{{background:#18181b;border-color:#27272a;box-shadow:0 12px 40px #0003}}.brand{{color:#fafafa}}p{{color:#a1a1aa}}.status{{background:{status_dark};color:{color_dark}}}}}
</style></head><body><main><div class="brand">tern</div>
<div class="status" aria-hidden="true"><svg width="22" height="22" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">{mark}</svg></div>
<h1>{title}</h1><p>{description}</p>
</main><script nonce="{nonce}">history.replaceState(null,"","/auth/callback");</script></body></html>"##
    )
}
