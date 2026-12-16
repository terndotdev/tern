//! A page an agent wrote, as tern draws it: with tern's theme in CSS variables
//! and a base sheet under its own styles, as upstream's
//! `injectHtmlRenderBootstrap` (`packages/shared/src/htmlRender.ts`).
//!
//! What tern adds goes ahead of all the page holds but its doctype. A parser
//! that meets a style or a script there opens the head for it, and takes a
//! `<html>` or `<head>` that follows as that same element.

use serde::Deserialize;
use tern_protocol::preview_automation::ConsoleMessage;

/// tern's colors and fonts for a page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Theme {
    pub dark: bool,
    /// Each with its `--`.
    pub variables: Vec<(&'static str, String)>,
}

/// Under the page's own styles, so any of it can be overridden.
const BASE_CSS: &str = "html{box-sizing:border-box;padding:8px;background:var(--background);color:var(--foreground);font-family:var(--font-sans);font-size:14px;line-height:1.5;-webkit-font-smoothing:antialiased;scrollbar-width:none}html::-webkit-scrollbar{display:none}body{margin:0}code,kbd,pre,samp{font-family:var(--font-mono)}:where(:focus-visible){outline:2px solid var(--ring)}:focus-visible{outline-width:2px!important;outline-offset:-2px!important}";

/// Runs ahead of the page's scripts in one drawn out of sight: it keeps what
/// they log, answers their dialogs, and gives them the frames a web view that
/// does not show would not.
const WATCH: &str = include_str!("page/watch.js");

/// The body of a function that answers a [`Look`] once the page has settled,
/// for [`crate::automation::parse`] to read.
pub const LOOK: &str = include_str!("page/look.js");

/// What [`LOOK`] saw of a page.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Look {
    /// How tall the page is, in CSS pixels.
    pub height: u32,
    pub console_messages: Vec<ConsoleMessage>,
}

/// `html` to draw out of sight for [`LOOK`].
pub fn to_look_at(html: &str, theme: &Theme) -> String {
    let head = format!("<style>{}</style><script>{WATCH}</script>", sheet(theme));
    match doctype_end(html) {
        Some(end) => format!("{}{head}{}", &html[..end], &html[end..]),
        None => format!("<!doctype html>{head}{html}"),
    }
}

fn sheet(theme: &Theme) -> String {
    let scheme = if theme.dark { "dark" } else { "light" };
    let variables: String = theme
        .variables
        .iter()
        .map(|(name, value)| {
            // A font's name is the user's to write, and closes nothing here.
            let value = value.replace(['<', '>', '{', '}', ';'], "");
            format!("{name}:{value};")
        })
        .collect();
    format!(":root{{color-scheme:{scheme};{variables}}}{BASE_CSS}")
}

/// Where the doctype ends, past the spaces and comments that may come first.
fn doctype_end(html: &str) -> Option<usize> {
    let mut rest = html.trim_start_matches('\u{feff}').trim_start();
    while let Some(comment) = rest.strip_prefix("<!--") {
        rest = comment.split_once("-->")?.1.trim_start();
    }
    let name = rest.get(..9)?;
    if !name.eq_ignore_ascii_case("<!doctype") {
        return None;
    }
    let end = rest.find('>')? + 1;
    Some(html.len() - rest.len() + end)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_theme_goes_ahead_of_the_page_and_after_its_doctype() {
        let theme = Theme {
            dark: true,
            variables: vec![("--font-sans", "a</style><script>".to_owned())],
        };
        let kept = |html: &str, before: &str| {
            let page = to_look_at(html, &theme);
            let (start, after) = page.split_once("<style>").expect("a style sheet");
            assert_eq!(start, before);
            assert!(after.starts_with(":root{color-scheme:dark;--font-sans:a/stylescript;}"));
            let body = html.strip_prefix(before).unwrap_or(html);
            assert!(after.ends_with(&format!("</script>{body}")), "{after}");
        };
        kept("<!DOCTYPE html><html><p>a", "<!DOCTYPE html>");
        kept(
            "\u{feff} <!-- a > b -->\n<!doctype html>\n<p>a",
            "\u{feff} <!-- a > b -->\n<!doctype html>",
        );
        kept("<p>a <!doctype html>", "<!doctype html>");
        kept("", "<!doctype html>");
        kept("<!-- never closed", "<!doctype html>");
        kept("<!doctyp\u{e9}", "<!doctype html>");
    }
}
