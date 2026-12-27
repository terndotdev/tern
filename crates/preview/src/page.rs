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

/// The body of a function that answers the [`News`] of a page on screen since
/// the last call, once there is some. It runs in tern's own world.
pub const LIVE: &str = include_str!("page/live.js");

/// The body of a function that answers the [`Room`] of a page as it is drawn
/// now. It runs in tern's own world.
pub const ROOM: &str = include_str!("page/room.js");

/// What [`ROOM`] saw of a page.
#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
pub struct Room {
    /// How wide and tall its web view lays it out, in CSS pixels.
    pub width: f32,
    pub height: f32,
    /// How tall the page is, in CSS pixels, measured as [`News::Height`] is.
    pub page: f32,
    /// Whether every image of the page is loaded, or failed to.
    pub drawn: bool,
}

/// What happens in a page the reader sees.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum News {
    /// How tall the page is now.
    Height(Measured),
    /// The reader clicked a link to this address.
    Open(String),
    /// The pointer came over the page, or left it.
    Over(bool),
    /// Whether the page took the wheel that just turned up or down over it
    /// ([`crate::wheel`]).
    Wheel(bool),
    /// The page is read whole and its scripts ran, so it hears what the reader
    /// does.
    Ready,
    /// The page is loaded, and its scripts are done drawing it as far as it
    /// shows. It says so once.
    Settled,
}

/// How tall a page is, as laid out at a width, both in CSS pixels.
#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
pub struct Measured {
    pub height: f32,
    pub width: f32,
}

/// The address to open outside tern for a link the reader clicked, or none for
/// one no browser or mail app takes.
pub fn link(url: &str) -> Option<String> {
    let url = url::Url::parse(url).ok()?;
    matches!(url.scheme(), "http" | "https" | "mailto").then(|| url.into())
}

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
    with_head(html, theme, &format!("<script>{WATCH}</script>"))
}

/// `html` to show the reader, which does not scroll up and down in itself
/// until [`scrolls`] lets it: the frame it shows in is as tall as it is.
pub fn to_show(html: &str, theme: &Theme) -> String {
    with_head(
        html,
        theme,
        &format!("<style id=\"{STILL}\">{STILL_CSS}</style>"),
    )
}

/// The body of a function that lets a page on screen scroll up and down in
/// itself, or keeps it from it.
pub fn scrolls(scrolls: bool) -> String {
    format!(
        "const sheet = document.getElementById(\"{STILL}\"); if (sheet) sheet.disabled = {scrolls}; return \"\";"
    )
}

/// The id of the style sheet that keeps a page shown from scrolling up and
/// down in itself.
const STILL: &str = "tern-still";

/// Over the page's own styles. A page can still scroll to the side, and its
/// scripts can still scroll it, as `overflow: hidden` lets them.
const STILL_CSS: &str = "html{overflow-y:hidden!important}";

/// The body of a function that gives a page on screen another theme.
pub fn restyle(theme: &Theme) -> String {
    let sheet = serde_json::Value::from(sheet(theme));
    format!(
        "const sheet = document.getElementById(\"{SHEET}\"); if (sheet) sheet.textContent = {sheet}; return \"\";"
    )
}

/// The id of tern's style sheet in a page.
const SHEET: &str = "tern-theme";

fn with_head(html: &str, theme: &Theme, script: &str) -> String {
    let head = format!("<style id=\"{SHEET}\">{}</style>{script}", sheet(theme));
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
            let (start, after) = page
                .split_once("<style id=\"tern-theme\">")
                .expect("a style sheet");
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

    #[test]
    fn a_link_opens_only_where_a_browser_or_mail_app_takes_it() {
        assert_eq!(
            link("https://example.com/a").as_deref(),
            Some("https://example.com/a")
        );
        assert_eq!(link("mailto:a@b.c").as_deref(), Some("mailto:a@b.c"));
        for refused in [
            "file:///etc/passwd",
            "javascript:alert(1)",
            "ssh://host",
            "a",
        ] {
            assert_eq!(link(refused), None, "{refused}");
        }
    }
}
