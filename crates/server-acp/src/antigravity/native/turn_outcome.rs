//! A failure a clean stop hid (`watchAntigravityPromptOutcome`), ported from upstream's
//! `apps/server/src/provider/acp/AntigravityTurnOutcome.ts`. agy reports an upstream API failure
//! as a chat message and `end_turn`, and its session log ends that turn with an error step, so the
//! check reads only steps the current prompt added, read only, from the session's own unlinked
//! database. Without that evidence a typed `refusal` still fails the turn.
//!
//! The user's own agy keeps its log in `antigravity-cli`, which tern's bridge reads with its own
//! copy of the check (`bridge/src/antigravityTurnOutcome.ts`). That copy differs from upstream's,
//! and [`AppDataDir::Local`] keeps its differences:
//! - a missing `conversations` folder is a session yet to write its first step, when no part of
//!   the way there is a link, where upstream proves nothing;
//! - JSON quota bodies (`"reason": "QUOTA_EXHAUSTED"`) and `Individual quota reached` are usage
//!   limits, with the reset in the body's `quotaResetTimeStamp`, `quotaResetDelay` or `retryDelay`;
//! - a reset delay of zero gives way to the next one, where upstream stops at the first.

use std::fs;
use std::io::ErrorKind;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use regex::Regex;
use rusqlite::types::ValueRef;
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use serde_json::{Map, Value};
use tern_server_provider::failure::{
    ProviderFailureInput, date_millis, iso_string, make_provider_failure,
};

use super::AppDataDir;
use super::paths::{EntryKind, managed_path, profile_root};
use crate::adapter::flavor::{PromptOutcome, PromptOutcomeCheck};
use crate::model::js::{JS_WS_CLASS, js_trim};

/// `CORTEX_STEP_TYPE_ERROR_MESSAGE` in the native trajectory.
const ERROR_STEP_TYPE: f64 = 17.0;
/// `CORTEX_STEP_TYPE_PLANNER_RESPONSE`: the model answered within this turn.
const PLANNER_RESPONSE_STEP_TYPE: f64 = 15.0;
/// `CORTEX_STEP_STATUS_DONE`.
const DONE_STEP_STATUS: f64 = 3.0;
/// The harness error text leads the payload; a Go stack trace follows it.
const MAX_ERROR_PAYLOAD_BYTES: i64 = 16_384;
const QUOTA_MESSAGE: &str = "You have reached your Antigravity quota for this period.";

/// A Go duration (`(?:\d+(?:\.\d+)?(?:ns|us|µs|μs|ms|h|m|s))+`).
const DURATION: &str = r"(?:[0-9]+(?:\.[0-9]+)?(?:ns|us|µs|μs|ms|h|m|s))+";

macro_rules! lazy_regex {
    ($name:ident, $source:expr) => {
        static $name: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(&$source).expect(stringify!($name)));
    };
}

// `\b` and `\w` are ASCII in upstream's patterns, and `\s` is JavaScript's.
// Antigravity 1.5 with a Google account writes "STATUS (code NNN): message". The lookbehind
// `(?<![A-Z_])` needs no port: a leftmost match starts where its run of capitals starts.
lazy_regex!(STATUS_ERROR, r"([A-Z_]+) \(code ([0-9]{3})\): (\P{Cc}+)");
// Newer Antigravity builds attach the HTTP JSON body, pretty or compact, to the error step.
lazy_regex!(
    ERROR_JSON_START,
    format!(r#"\{{[{JS_WS_CLASS}]*"error"[{JS_WS_CLASS}]*:"#)
);
lazy_regex!(QUOTA_EXHAUSTED, r"(?-u:\b)reason:QUOTA_EXHAUSTED(?-u:\b)");
// Claude rejects a saved thinking block without a valid signature. It sits in the native
// history, so every later prompt to that session fails the same way.
lazy_regex!(
    INVALID_THINKING_SIGNATURE,
    r"(?-u:\b)messages\.[0-9]+\.content\.[0-9]+(?:\.thinking\.signature: Field required|: Invalid `signature` in `thinking` block)"
);
lazy_regex!(
    RESET_TIMESTAMP,
    format!(r"(?-u:\b)quotaResetTimeStamp:([^{JS_WS_CLASS}\]]+)")
);
// The lookahead `(?=[\s\]])` is matched as one more character, which leaves the capture as it is.
lazy_regex!(
    RESET_DELAY,
    format!(r"(?-u:\b)quotaResetDelay:({DURATION})[{JS_WS_CLASS}\]]")
);
// google.rpc.RetryInfo, which plain rate limits carry instead of a quota reset.
lazy_regex!(
    RETRY_DELAY,
    format!(r"(?-u:\b)retryDelay:({DURATION})[{JS_WS_CLASS}\]]")
);
// Antigravity 1.5 may state the reset only in the message: "... Resets in 4m42s.". The lookahead
// `(?!\w|\.\d)` is matched as the end, or one character that is neither, or a dot without a digit.
lazy_regex!(
    RESETS_IN,
    format!(r"(?-u:\b)Resets in ({DURATION})(?:$|[^A-Za-z0-9_.]|\.(?:$|[^0-9]))")
);
lazy_regex!(
    GO_DURATION_PART,
    r"([0-9]+(?:\.[0-9]+)?)(ns|us|µs|μs|ms|h|m|s)"
);
// What tern's bridge reads besides, for the user's own agy.
lazy_regex!(
    JSON_QUOTA_EXHAUSTED,
    format!(r#""reason"[{JS_WS_CLASS}]*:[{JS_WS_CLASS}]*"QUOTA_EXHAUSTED""#)
);
lazy_regex!(
    INDIVIDUAL_QUOTA_REACHED,
    r"(?-u:\b)Individual quota reached(?-u:\b)"
);
lazy_regex!(
    JSON_RESET_TIMESTAMP,
    format!(r#""quotaResetTimeStamp"[{JS_WS_CLASS}]*:[{JS_WS_CLASS}]*"([^"]+)""#)
);
lazy_regex!(
    JSON_RESET_DELAY,
    format!(r#""quotaResetDelay"[{JS_WS_CLASS}]*:[{JS_WS_CLASS}]*"({DURATION})""#)
);
lazy_regex!(
    JSON_RETRY_DELAY,
    format!(r#""retryDelay"[{JS_WS_CLASS}]*:[{JS_WS_CLASS}]*"({DURATION})""#)
);

/// The current time in epoch milliseconds (`DateTime.now`).
pub(crate) type Clock = Arc<dyn Fn() -> i64 + Send + Sync>;

/// The system clock.
#[allow(
    dead_code,
    reason = "Antigravity's flavor watches prompts on the system clock"
)]
pub(crate) fn system_clock() -> Clock {
    Arc::new(|| {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |since| since.as_millis() as i64)
    })
}

/// The last step a prompt added (`LastStep`).
struct LastStep {
    step_type: f64,
    status: Option<f64>,
    payload: Option<Vec<u8>>,
    reached_model: bool,
}

fn number(value: ValueRef<'_>) -> Option<f64> {
    match value {
        ValueRef::Integer(value) => Some(value as f64),
        ValueRef::Real(value) => Some(value),
        _ => None,
    }
}

/// `readSteps`: `read` over the session's steps, read only; `None` when there is no steps table.
fn read_steps<A>(
    file: &Path,
    read: impl FnOnce(&Connection) -> rusqlite::Result<A>,
) -> rusqlite::Result<Option<A>> {
    let database = Connection::open_with_flags(file, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    database.busy_timeout(Duration::from_millis(100))?;
    let has_steps = database
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'steps'",
            [],
            |_| Ok(()),
        )
        .optional()?
        .is_some();
    if has_steps {
        read(&database).map(Some)
    } else {
        Ok(None)
    }
}

/// `lastStepIndex`: the last step's index, or -1.
fn last_step_index(database: &Connection) -> rusqlite::Result<f64> {
    database.query_row("SELECT max(idx) AS idx FROM steps", [], |row| {
        Ok(number(row.get_ref(0)?).unwrap_or(-1.0))
    })
}

/// `lastStepAfter`: the last step after `index`, and whether the model answered after it.
fn last_step_after(database: &Connection, index: f64) -> rusqlite::Result<Option<LastStep>> {
    let has_status = database
        .query_row(
            "SELECT 1 FROM pragma_table_info('steps') WHERE name = 'status'",
            [],
            |_| Ok(()),
        )
        .optional()?
        .is_some();
    let status = if has_status { "status" } else { "NULL" };
    let row = database
        .query_row(
            &format!(
                "SELECT step_type AS type, {status} AS status, substr(step_payload, 1, ?) AS payload FROM steps WHERE idx > ? ORDER BY idx DESC LIMIT 1"
            ),
            params![MAX_ERROR_PAYLOAD_BYTES, index],
            |row| {
                Ok((
                    number(row.get_ref(0)?),
                    number(row.get_ref(1)?),
                    match row.get_ref(2)? {
                        ValueRef::Blob(bytes) => Some(bytes.to_vec()),
                        _ => None,
                    },
                ))
            },
        )
        .optional()?;
    let Some((Some(step_type), status, payload)) = row else {
        return Ok(None);
    };
    let reached_model = database
        .query_row(
            "SELECT 1 FROM steps WHERE idx > ? AND step_type = ? LIMIT 1",
            params![index, PLANNER_RESPONSE_STEP_TYPE],
            |_| Ok(()),
        )
        .optional()?
        .is_some();
    Ok(Some(LastStep {
        step_type,
        status,
        payload,
        reached_model,
    }))
}

/// The match of `API_ERROR`,
/// `/Error (\d{3}), Message: ((?:(?!, Status: |Error \d{3}, Message: ).)+), Status: ([A-Z_]+|\d{3}[^,\n]*)/s`:
/// the Go harness's rendering of a Google API error, as the agent's `api_errors.py` reads it.
/// Status is a gRPC code, or an HTTP status line such as "502 Bad Gateway". A message stops at
/// the next error, so each start scans its own span and the match stays linear. Rust's `regex`
/// has no lookahead, so this scans as the pattern matches: from each start, the message runs to
/// the first `, Status: ` or the next error.
fn api_error(text: &str) -> Option<(String, String, String)> {
    const STATUS: &str = ", Status: ";
    // "Error ddd, Message: " at `at`, with its status digits.
    let error_at = |at: usize| -> Option<&str> {
        let rest = text.get(at..)?.strip_prefix("Error ")?;
        let digits = rest
            .get(..3)
            .filter(|digits| digits.bytes().all(|b| b.is_ascii_digit()))?;
        rest[3..].starts_with(", Message: ").then_some(digits)
    };
    for (start, _) in text.match_indices("Error ") {
        let Some(http_status) = error_at(start) else {
            continue;
        };
        let message_start = start + "Error 000, Message: ".len();
        let message_end = text[message_start..]
            .char_indices()
            .map(|(offset, _)| message_start + offset)
            .find(|&at| text[at..].starts_with(STATUS) || error_at(at).is_some())
            .unwrap_or(text.len());
        if message_end == message_start || !text[message_end..].starts_with(STATUS) {
            continue;
        }
        let rest = &text[message_end + STATUS.len()..];
        let capitals = rest
            .bytes()
            .take_while(|b| b.is_ascii_uppercase() || *b == b'_')
            .count();
        let status = if capitals > 0 {
            &rest[..capitals]
        } else if rest.len() >= 3 && rest.as_bytes()[..3].iter().all(u8::is_ascii_digit) {
            let line = rest[3..]
                .find([',', '\n'])
                .map_or(rest.len(), |end| end + 3);
            &rest[..line]
        } else {
            continue;
        };
        return Some((
            http_status.to_owned(),
            text[message_start..message_end].to_owned(),
            status.to_owned(),
        ));
    }
    None
}

/// `statusError`: STATUS_ERROR's groups in API_ERROR's order: HTTP status, message, status name.
fn status_error(text: &str) -> Option<(String, String, String)> {
    let captures = STATUS_ERROR.captures(text)?;
    Some((
        captures[2].to_owned(),
        captures[3].to_owned(),
        captures[1].to_owned(),
    ))
}

/// `balancedJsonObject`: the JSON object that opens at `start`, by its braces outside strings.
fn balanced_json_object(text: &str, start: usize) -> Option<&str> {
    let (mut depth, mut in_string, mut escaped) = (0i64, false, false);
    for (offset, byte) in text.as_bytes()[start..].iter().enumerate() {
        if in_string {
            if escaped {
                escaped = false;
            } else if *byte == b'\\' {
                escaped = true;
            } else if *byte == b'"' {
                in_string = false;
            }
            continue;
        }
        match byte {
            b'"' => in_string = true,
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(&text[start..start + offset + 1]);
                }
            }
            _ => {}
        }
    }
    None
}

/// `decodeVerificationErrorInfo`: a `VALIDATION_REQUIRED` detail, as its `metadata`.
fn verification_error_info(detail: &Value) -> Option<Option<&Map<String, Value>>> {
    let detail = detail.as_object()?;
    let is = |key: &str, value: &str| detail.get(key).and_then(Value::as_str) == Some(value);
    if !is("@type", "type.googleapis.com/google.rpc.ErrorInfo")
        || !is("domain", "cloudcode-pa.googleapis.com")
        || !is("reason", "VALIDATION_REQUIRED")
    {
        return None;
    }
    match detail.get("metadata") {
        None | Some(Value::Null) => Some(None),
        Some(Value::Object(metadata)) => Some(Some(metadata)),
        Some(_) => None,
    }
}

/// `verificationErrorInfo`: the account verification an error's HTTP body asks for, as the URL
/// it names, if any.
fn verification_error(text: &str) -> Option<Option<Value>> {
    for found in ERROR_JSON_START.find_iter(text) {
        let Some(json) = balanced_json_object(text, found.start()) else {
            continue;
        };
        let Ok(Value::Object(response)) = serde_json::from_str::<Value>(json) else {
            continue;
        };
        let Some(error) = response.get("error").and_then(Value::as_object) else {
            continue;
        };
        if error.get("code").and_then(Value::as_f64) != Some(403.0)
            || error.get("status").and_then(Value::as_str) != Some("PERMISSION_DENIED")
        {
            continue;
        }
        let Some(details) = error.get("details").and_then(Value::as_array) else {
            continue;
        };
        if let Some(metadata) = details.iter().find_map(verification_error_info) {
            return Some(metadata.and_then(|metadata| metadata.get("validation_url").cloned()));
        }
    }
    None
}

/// A Go duration's milliseconds.
fn duration_ms(duration: &str) -> f64 {
    GO_DURATION_PART
        .captures_iter(duration)
        .map(|part| {
            let unit = match &part[2] {
                "ns" => 1e-6,
                "us" | "µs" | "μs" => 1e-3,
                "ms" => 1.0,
                "s" => 1_000.0,
                "m" => 60_000.0,
                _ => 3_600_000.0,
            };
            part[1].parse::<f64>().unwrap_or(0.0) * unit
        })
        .sum()
}

/// `now` plus a delay, as ISO text; `None` past a JavaScript date's range, where upstream's
/// `formatIso` would throw.
fn after(now: i64, delay_ms: f64) -> Option<String> {
    let at = (now as f64 + delay_ms).trunc();
    (at.abs() <= 8.64e15).then(|| iso_string(at as i64))
}

fn first_capture<'a>(pattern: &Regex, text: &'a str) -> Option<&'a str> {
    pattern
        .captures(text)
        .and_then(|captures| captures.get(1))
        .map(|capture| capture.as_str())
}

/// `resetAtFrom`: when the quota resets. `makeProviderFailure` drops a timestamp that does not
/// parse, so the delay stands in for it.
fn reset_at_from(text: &str, now: Option<i64>, app_data: AppDataDir) -> Option<String> {
    let parses = |timestamp: &&str| date_millis(timestamp).is_some();
    match app_data {
        AppDataDir::Managed => {
            if let Some(timestamp) = first_capture(&RESET_TIMESTAMP, text).filter(parses) {
                return Some(timestamp.to_owned());
            }
            let delay = first_capture(&RESET_DELAY, text)
                .or_else(|| first_capture(&RETRY_DELAY, text))
                .or_else(|| first_capture(&RESETS_IN, text))?;
            let now = now?;
            let delay_ms = duration_ms(delay);
            if delay_ms > 0.0 {
                after(now, delay_ms)
            } else {
                None
            }
        }
        AppDataDir::Local => {
            for pattern in [&RESET_TIMESTAMP, &JSON_RESET_TIMESTAMP] {
                if let Some(timestamp) = first_capture(pattern, text).filter(parses) {
                    return Some(timestamp.to_owned());
                }
            }
            let now = now?;
            [
                &RESET_DELAY,
                &JSON_RESET_DELAY,
                &RETRY_DELAY,
                &JSON_RETRY_DELAY,
                &RESETS_IN,
            ]
            .into_iter()
            .filter_map(|pattern| first_capture(pattern, text))
            .map(duration_ms)
            .find(|delay_ms| *delay_ms > 0.0)
            .and_then(|delay_ms| after(now, delay_ms))
        }
    }
}

fn failure(input: ProviderFailureInput<'_>) -> Value {
    make_provider_failure(&input)
}

fn reusable(failure: Value) -> PromptOutcome {
    PromptOutcome::Failed {
        failure,
        thread_disposition: "reusable".to_owned(),
        resume_with: None,
    }
}

/// `turnFailure`: the failure the prompt's answer and its last step show, if any.
fn turn_failure(
    stop_reason: Option<&str>,
    step: Option<&LastStep>,
    now: Option<i64>,
    app_data: AppDataDir,
) -> Option<PromptOutcome> {
    // `new TextDecoder().decode`: lossy, without a leading byte order mark.
    let error_text = step
        .filter(|step| step.step_type == ERROR_STEP_TYPE)
        .map(|step| {
            let text = String::from_utf8_lossy(step.payload.as_deref().unwrap_or_default());
            text.strip_prefix('\u{FEFF}').unwrap_or(&text).to_owned()
        });
    let refusal = stop_reason == Some("refusal");
    // The agent maps only the SDK's QUOTA_EXHAUSTED stop reason to `refusal`.
    if error_text.is_none() && !refusal {
        return None;
    }
    let text = error_text.unwrap_or_default();
    let api_error = api_error(&text).or_else(|| status_error(&text));
    let local = app_data == AppDataDir::Local;
    let local_quota =
        local && (JSON_QUOTA_EXHAUSTED.is_match(&text) || INDIVIDUAL_QUOTA_REACHED.is_match(&text));
    if refusal || QUOTA_EXHAUSTED.is_match(&text) {
        let reset_at = reset_at_from(&text, now, app_data);
        return Some(reusable(failure(ProviderFailureInput {
            class: Some("usage_limit"),
            message: Some(QUOTA_MESSAGE),
            code: Some(
                api_error
                    .as_ref()
                    .map_or("QUOTA_EXHAUSTED", |(_, _, status)| status),
            ),
            retryable: Some(true),
            reset_at: reset_at.as_deref(),
            ..ProviderFailureInput::default()
        })));
    }
    if INVALID_THINKING_SIGNATURE.is_match(&text) {
        return Some(PromptOutcome::Failed {
            failure: failure(ProviderFailureInput {
                class: Some("provider_error"),
                message: Some(
                    "Antigravity's saved conversation can no longer be sent to the model. The next message starts a fresh Antigravity session with this thread's context.",
                ),
                code: Some("INVALID_THINKING_SIGNATURE"),
                retryable: Some(true),
                ..ProviderFailureInput::default()
            }),
            thread_disposition: "broken".to_owned(),
            resume_with: None,
        });
    }
    if let Some(verification_url) = verification_error(&text) {
        return Some(reusable(failure(ProviderFailureInput {
            class: Some("permission_error"),
            message: Some("Verify your Google account, then retry this turn."),
            code: Some("VALIDATION_REQUIRED"),
            retryable: Some(false),
            verification_url: verification_url.as_ref(),
            ..ProviderFailureInput::default()
        })));
    }
    let Some((http_status, message, status)) = api_error else {
        if local_quota {
            let reset_at = reset_at_from(&text, now, app_data);
            return Some(reusable(failure(ProviderFailureInput {
                class: Some("usage_limit"),
                message: Some(QUOTA_MESSAGE),
                code: Some("QUOTA_EXHAUSTED"),
                retryable: Some(true),
                reset_at: reset_at.as_deref(),
                ..ProviderFailureInput::default()
            })));
        }
        return Some(reusable(failure(ProviderFailureInput {
            class: Some("provider_error"),
            message: Some("Antigravity stopped this turn because of an error."),
            ..ProviderFailureInput::default()
        })));
    };
    let rate_limited = http_status == "429" || status == "RESOURCE_EXHAUSTED" || local_quota;
    // A 404 before the model answered is an unknown or unentitled model; after, a transient edge
    // error.
    let transient_not_found = http_status == "404" && step.is_some_and(|step| step.reached_model);
    let reset_at = reset_at_from(&text, now, app_data);
    let failure = failure(ProviderFailureInput {
        class: Some(if rate_limited {
            "usage_limit"
        } else {
            "provider_error"
        }),
        message: Some(js_trim(&message)),
        code: Some(status.as_str()),
        retryable: Some(
            rate_limited
                || transient_not_found
                || http_status.parse::<u16>().is_ok_and(|code| code >= 500),
        ),
        reset_at: reset_at.as_deref(),
        ..ProviderFailureInput::default()
    });
    Some(if transient_not_found {
        PromptOutcome::Failed {
            failure,
            thread_disposition: "reusable".to_owned(),
            resume_with: Some("continue".to_owned()),
        }
    } else {
        reusable(failure)
    })
}

/// `NATIVE_SESSION_ID` (`/^[\w-]+$/`).
fn is_native_session_id(id: &str) -> bool {
    !id.is_empty()
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// `unlinkedDirectoryPrefix` (tern's bridge): every part of the way that exists is a real folder
/// at its canonical path, and the first missing part ends the check.
fn unlinked_directory_prefix(profile_root: &Path, segments: &[&str]) -> bool {
    let mut current = profile_root.to_path_buf();
    for segment in segments {
        current.push(segment);
        let info = match fs::symlink_metadata(&current) {
            Ok(info) => info,
            Err(error) => return error.kind() == ErrorKind::NotFound,
        };
        if info.file_type().is_symlink() || !info.is_dir() {
            return false;
        }
        if fs::canonicalize(&current).ok().as_ref() != Some(&current) {
            return false;
        }
    }
    true
}

/// The session's log as it was before the prompt.
struct Before {
    root: PathBuf,
    /// The database's device and inode, or `None` when this prompt creates it.
    identity: Option<(u64, u64)>,
    start_index: f64,
}

/// The check `watch_prompt_outcome` arms.
struct OutcomeCheck {
    app_data: AppDataDir,
    session_id: String,
    clock: Clock,
    /// `None` reads only the typed stop reason.
    before: Option<Before>,
}

impl OutcomeCheck {
    fn segments(&self) -> [String; 3] {
        [
            self.app_data.name().to_owned(),
            "conversations".to_owned(),
            format!("{}.db", self.session_id),
        ]
    }
}

impl PromptOutcomeCheck for OutcomeCheck {
    fn check(&self, result: &Value, retired: bool) -> Option<PromptOutcome> {
        let stop_reason = result.get("stopReason").and_then(Value::as_str);
        let Some(before) = &self.before else {
            return turn_failure(stop_reason, None, Some((self.clock)()), self.app_data);
        };
        // The same file as before the prompt, or one this prompt created, still unlinked.
        let segments = self.segments();
        let segments: Vec<&str> = segments.iter().map(String::as_str).collect();
        let after = managed_path(&before.root, &segments, EntryKind::File);
        let same_file = after.as_ref().is_some_and(|after| {
            before
                .identity
                .is_none_or(|identity| identity == (after.info.dev(), after.info.ino()))
        });
        let step = match after.filter(|_| same_file) {
            Some(after) => read_steps(&after.path, |database| {
                last_step_after(database, before.start_index)
            })
            .unwrap_or_else(|_| {
                tracing::warn!("Could not read the Antigravity session log after the prompt.");
                None
            })
            .flatten(),
            None => None,
        };
        // A retired prompt's check runs long after the error, so a relative delay has no anchor.
        let now = (!retired).then(|| (self.clock)());
        let failure = turn_failure(stop_reason, step.as_ref(), now, self.app_data);
        // The reply finished but session/prompt never answered.
        let finished = retired
            && failure.is_none()
            && step.as_ref().is_some_and(|step| {
                step.step_type == PLANNER_RESPONSE_STEP_TYPE
                    && step.status == Some(DONE_STEP_STATUS)
            });
        if finished {
            Some(PromptOutcome::Completed)
        } else {
            failure
        }
    }
}

/// `watchAntigravityPromptOutcome`: arms the check before the prompt is sent, noting where the
/// session's log ends.
#[allow(dead_code, reason = "Antigravity's flavor watches its prompts")]
pub(crate) fn watch_prompt_outcome(
    profile_directory: &Path,
    app_data: AppDataDir,
    session_id: &str,
    clock: Clock,
) -> Arc<dyn PromptOutcomeCheck> {
    let mut check = OutcomeCheck {
        app_data,
        session_id: session_id.to_owned(),
        clock,
        before: None,
    };
    if !is_native_session_id(session_id) {
        return Arc::new(check);
    }
    let segments = check.segments();
    let segments: Vec<&str> = segments.iter().map(String::as_str).collect();
    let before = (|| {
        let root = profile_root(profile_directory)?;
        if managed_path(&root, &segments[..2], EntryKind::Directory).is_none() {
            return (app_data == AppDataDir::Local
                && unlinked_directory_prefix(&root, &segments[..2]))
            .then_some((root, None, Some(-1.0)));
        }
        match managed_path(&root, &segments, EntryKind::File) {
            // A path that exists but fails the proof is a link or other foreign entry.
            None => {
                let present = fs::symlink_metadata(
                    segments
                        .iter()
                        .fold(root.clone(), |path, segment| path.join(segment)),
                )
                .is_ok();
                (!present).then_some((root, None, Some(-1.0)))
            }
            Some(database) => Some((root, Some((database.info.dev(), database.info.ino())), None)),
        }
    })();
    let Some((root, identity, start_index)) = before else {
        tracing::warn!("The Antigravity session log is not this session's own file.");
        return Arc::new(check);
    };
    let start_index = match start_index {
        Some(start_index) => start_index,
        None => {
            let file = segments
                .iter()
                .fold(root.clone(), |path, segment| path.join(segment));
            match read_steps(&file, last_step_index) {
                Ok(index) => index.unwrap_or(-1.0),
                Err(_) => {
                    tracing::warn!("Could not read the Antigravity session log before the prompt.");
                    return Arc::new(check);
                }
            }
        }
    };
    check.before = Some(Before {
        root,
        identity,
        start_index,
    });
    Arc::new(check)
}
