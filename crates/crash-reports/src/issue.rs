//! The GitHub issue a report can be filed as.

use url::Url;

use crate::report::{Cause, Report};

/// Where a report can be made public, when the user chooses to.
const NEW_ISSUE: &str = "https://github.com/terndotdev/tern/issues/new";

impl Report {
    /// The page that files the report as an issue, with a short summary in it.
    /// The details do not fit: Windows opens no address over 2,083 characters.
    pub fn issue_url(&self) -> String {
        /// How long each part may get once it is encoded.
        const TITLE: usize = 300;
        const SUMMARY: usize = 1300;
        let title = match &self.cause {
            Cause::Panic { panics } => {
                let place = panics.first().and_then(|panic| panic.location.as_deref());
                format!("tern panicked at {}", place.unwrap_or("an unknown place"))
            }
            Cause::Crash { crash } => format!("tern crashed with {}", crash.name),
            Cause::Abnormal | Cause::Restart => "tern quit unexpectedly".into(),
        };
        let summary = self.summary();
        let (title, summary) = (fitting(&title, TITLE), fitting(&summary, SUMMARY));
        let body = format!(
            "{summary}\n<!-- Copy report in tern's dialog copies the rest. Paste it here, and say \
             what you were doing. -->\n"
        );
        match Url::parse_with_params(NEW_ISSUE, [("title", title), ("body", &body)]) {
            Ok(url) => url.into(),
            Err(_) => NEW_ISSUE.into(),
        }
    }
}

/// As much of the start of `text` as takes `room` characters in an address.
fn fitting(text: &str, room: usize) -> &str {
    let mut used = 0;
    let end = text.char_indices().find(|(_, c)| {
        used += match c {
            ' ' | '-' | '_' | '.' | '*' => 1,
            c if c.is_ascii_alphanumeric() => 1,
            // `%` and two digits for each byte.
            c => 3 * c.len_utf8(),
        };
        used > room
    });
    &text[..end.map_or(text.len(), |(at, _)| at)]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::panics::Panic;
    use crate::report::Left;
    use crate::testing;

    fn panicked(panic: Panic) -> Report {
        let left = Left {
            panics: vec![panic],
            crash: None,
        };
        Report::new(testing::run(), left, None)
    }

    #[test]
    fn the_issue_address_is_short_enough_to_open_on_windows() {
        let mut panic = testing::panic(testing::run().seen_at);
        panic.location = Some("한글/".repeat(200));
        panic.message = "&?#% ".repeat(400);
        let report = panicked(panic);
        let url = report.issue_url();
        assert!(url.starts_with("https://github.com/terndotdev/tern/issues/new?title="));
        assert!(url.len() <= 2083, "{}", url.len());
        assert!(!url.contains("```"));
    }
}
