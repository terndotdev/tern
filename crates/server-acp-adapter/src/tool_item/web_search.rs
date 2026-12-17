//! A search call an agent ran on the web, ported from upstream's `adapter.ts`
//! (`acpBackendWebSearch` and `trimCitationUrl`).

use std::collections::HashSet;
use std::sync::LazyLock;

use regex::{NoExpand, Regex};
use serde_json::{Map, Number, Value};
use tern_server_acp_core::model::js::JS_WS_CLASS;
use tern_server_acp_core::policy::unknown_record;
use tern_server_provider::tool_activity::js_key_order;
use tern_server_wire::schema::js_trim;

use super::output::text_from_unknown;

#[expect(
    clippy::expect_used,
    reason = "all four callers pass short fixed literals and interpolate only JS_WS_CLASS"
)]
fn regex(pattern: &str) -> Regex {
    Regex::new(&pattern.replace("{ws}", JS_WS_CLASS)).expect("the pattern compiles")
}

// JavaScript's `/iu` folds case as Rust's `(?i)` does, `ſ` and the Kelvin sign included.
static WEB_SEARCH_TITLE: LazyLock<Regex> = LazyLock::new(|| {
    regex(
        r"(?i)^[{ws}]*(?:web search|search the web|(?:run(?:ning)?[{ws}]+)?(?:web_search|search_web)[{ws}]*$)",
    )
});
static TRAILING_COLON: LazyLock<Regex> = LazyLock::new(|| regex(r":[{ws}]*$"));
// Antigravity titles the call "Running search_web".
static TOOL_NAME_TITLE: LazyLock<Regex> = LazyLock::new(|| {
    regex(r"(?i)^[{ws}]*(?:run(?:ning)?[{ws}]+)?(?:web_search|search_web)[{ws}]*$")
});
static URL: LazyLock<Regex> = LazyLock::new(|| regex(r#"https?://[^{ws}<>"]+"#));

const WEB_SEARCH_VARIANTS: [&str; 5] = [
    "xsearch",
    "websearch",
    "web_search",
    "search_web",
    "web-search",
];

/// What [`acp_backend_web_search`] finds: the query and the result URLs, in order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct BackendWebSearch {
    pub(crate) query: Option<String>,
    pub(crate) results: Vec<String>,
}

/// `String(number)`: JavaScript's shortest form of a number.
fn js_number_string(number: &Number) -> String {
    let value = match (number.as_i64(), number.as_u64()) {
        (Some(value), _) if value.unsigned_abs() < (1 << 53) => return value.to_string(),
        (_, Some(value)) if value < (1 << 53) => return value.to_string(),
        _ => number.as_f64().unwrap_or(f64::NAN),
    };
    js_f64_string(value)
}

/// `Number.prototype.toString()` for a finite `f64`.
fn js_f64_string(value: f64) -> String {
    if value.is_nan() {
        return "NaN".to_owned();
    }
    if value == 0.0 {
        return "0".to_owned();
    }
    if value.is_infinite() {
        return if value > 0.0 { "Infinity" } else { "-Infinity" }.to_owned();
    }
    if value < 0.0 {
        return format!("-{}", js_f64_string(-value));
    }
    // Rust's `{:e}` writes the shortest digits that read back as the same value.
    let scientific = format!("{value:e}");
    #[expect(
        clippy::expect_used,
        reason = "LowerExp always formats a finite float with an e delimiter"
    )]
    let (mantissa, exponent) = scientific
        .split_once('e')
        .expect("`{:e}` writes an exponent");
    let digits: String = mantissa.chars().filter(|c| *c != '.').collect();
    let k = digits.len() as i64;
    #[expect(
        clippy::expect_used,
        reason = "a finite f64 has an integer base-ten exponent between -324 and 308"
    )]
    let n = exponent.parse::<i64>().expect("the exponent is an integer") + 1;
    if k <= n && n <= 21 {
        format!("{digits}{}", "0".repeat((n - k) as usize))
    } else if 0 < n && n <= 21 {
        format!("{}.{}", &digits[..n as usize], &digits[n as usize..])
    } else if -6 < n && n <= 0 {
        format!("0.{}{digits}", "0".repeat((-n) as usize))
    } else {
        let e = n - 1;
        let sign = if e >= 0 { '+' } else { '-' };
        let exponent = e.abs();
        if k == 1 {
            format!("{digits}e{sign}{exponent}")
        } else {
            format!("{}.{}e{sign}{exponent}", &digits[..1], &digits[1..])
        }
    }
}

/// `trimCitationUrl`: a URL found in prose without the punctuation or closing bracket after it
/// that is not part of it.
pub(crate) fn trim_citation_url(raw: &str) -> String {
    let mut url = raw.to_owned();
    loop {
        let trimmed = url.trim_end_matches(['.', ',', ';', ':']);
        let close = trimmed.chars().last();
        let open = match close {
            Some(')') => Some('('),
            Some(']') => Some('['),
            _ => None,
        };
        if let (Some(open), Some(close)) = (open, close)
            && trimmed.matches(open).count() < trimmed.matches(close).count()
        {
            url = trimmed[..trimmed.len() - 1].to_owned();
        } else if trimmed == url {
            return url;
        } else {
            url = trimmed.to_owned();
        }
    }
}

/// `acpBackendWebSearch`: the query and result URLs of a call that searched the web, known by its
/// input variant, its output's `search` action or its title. `None` for any other call.
pub(crate) fn acp_backend_web_search(
    raw_input: Option<&Map<String, Value>>,
    raw_output: Option<&Value>,
    title: Option<&str>,
) -> Option<BackendWebSearch> {
    let field = |record: Option<&Map<String, Value>>, key: &str| -> Option<Value> {
        record.and_then(|record| record.get(key)).cloned()
    };
    let variant = raw_input
        .and_then(|record| record.get("variant"))
        .and_then(Value::as_str)
        .map(str::to_lowercase)
        .unwrap_or_default();
    let raw_output_record = unknown_record(raw_output);
    let action = unknown_record(raw_output_record.and_then(|record| record.get("action")));
    let is_web_search_title = WEB_SEARCH_TITLE.is_match(title.unwrap_or(""));
    let is_web_search_variant = WEB_SEARCH_VARIANTS.contains(&variant.as_str());
    let is_search_action = action
        .and_then(|action| action.get("type"))
        .and_then(Value::as_str)
        == Some("search");
    if !is_web_search_variant && !is_search_action && !is_web_search_title {
        return None;
    }
    let args = raw_output_record
        .and_then(|record| record.get("input"))
        .and_then(Value::as_str)
        .and_then(|input| serde_json::from_str::<Value>(input).ok())
        .and_then(|value| match value {
            Value::Object(args) => Some(js_key_order(args)),
            _ => None,
        });
    let args_text = args
        .iter()
        .flatten()
        .filter_map(|(key, value)| match value {
            Value::String(text) => Some(format!("{key}: {text}")),
            Value::Number(number) => Some(format!("{key}: {}", js_number_string(number))),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join(", ");
    let candidates = [
        field(action, "query"),
        field(args.as_ref(), "query"),
        field(raw_input, "query"),
        field(raw_input, "search_query"),
        field(raw_input, "q"),
        Some(Value::String(args_text)),
    ];
    let query = candidates.iter().find_map(|value| {
        value
            .as_ref()
            .and_then(Value::as_str)
            .map(js_trim)
            .filter(|text| !text.is_empty())
            .map(str::to_owned)
    });
    // `new Set<string>()`: each URL once, in the order first found.
    let mut seen = HashSet::new();
    let mut results = Vec::new();
    let mut add = |results: &mut Vec<String>, url: String| {
        if seen.insert(url.clone()) {
            results.push(url);
        }
    };
    let sources = action
        .and_then(|action| action.get("sources"))
        .and_then(Value::as_array);
    for source in sources.into_iter().flatten() {
        let url = unknown_record(Some(source))
            .and_then(|source| source.get("url"))
            .and_then(Value::as_str)
            .map(js_trim)
            .filter(|url| !url.is_empty());
        if let Some(url) = url {
            add(&mut results, url.to_owned());
        }
    }
    if results.is_empty()
        && let Some(text) = raw_output.and_then(text_from_unknown)
    {
        for found in URL.find_iter(&text) {
            add(&mut results, trim_citation_url(found.as_str()));
        }
    }
    Some(BackendWebSearch { query, results })
}

/// The label of a web search item: the call's title, or `fallback`, without a trailing colon,
/// and "Web search" for a title that only names the tool.
pub(crate) fn web_search_label(title: Option<&Value>, fallback: &str) -> String {
    let label = super::output::non_empty_text(title, fallback);
    let label = TRAILING_COLON.replacen(&label, 1, "");
    TOOL_NAME_TITLE
        .replacen(&label, 1, NoExpand("Web search"))
        .into_owned()
}
