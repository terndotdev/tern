//! A code block in the conversation, as upstream's `MarkdownCodeBlock`
//! (`upstream/apps/web/src/components/chat/MarkdownCodeBlock.tsx`): a header
//! row with the language's badge on the left and the wrap toggle and copy
//! button on the right, over the colored code.
//!
//! The text view draws code blocks with its actions pinned to the top right,
//! so the conversation's Markdown takes its code fences out of the text view
//! and draws them here, with the code itself in a text view of its own.

use std::collections::HashSet;
use std::sync::Arc;

use gpui_kit::component::text::{MarkdownNode, MarkdownParseContext, TextView, markdown_ast};
use gpui_kit::component::{ActiveTheme as _, Selectable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::text::t;
use tern_ui::copy_feedback::CopyButton;
use tern_ui::look::{self, Lucide};

/// The name the conversation's code blocks parse under.
pub const NAME: &str = "tern-code-block";

/// The height of the row over the code, `chat-markdown-codeblock-header`.
const HEADER_HEIGHT: f32 = 30.;

/// What runs a code block's shell command in a terminal of the thread.
pub type RunCommand = Arc<dyn Fn(String, &mut Window, &mut App) + Send + Sync>;

/// What find marks in a message's code blocks.
#[derive(Debug, Clone, PartialEq)]
pub struct CodeFind {
    pub query: SharedString,
    /// Where each block with a match starts in the message's source.
    pub blocks: Arc<[usize]>,
    /// The selected match, when it is in a code block: where its block
    /// starts and which of the block's matches it is.
    pub active: Option<(usize, usize)>,
    /// The navigation that selected it, while the view should scroll to it.
    pub reveal: Option<u64>,
}

/// A code fence as parsed.
struct Fence {
    lang: SharedString,
    code: SharedString,
    /// The command its run button runs, when it has one.
    command: Option<String>,
}

/// The code blocks whose long lines run on instead of wrapping, by the
/// message and where the block starts in it. Lines wrap by default, as
/// upstream's; the choice lasts while the app runs.
#[derive(Default)]
struct Unwrapped(HashSet<(SharedString, usize)>);

impl Global for Unwrapped {}

/// The language a fence draws under, upstream's `extractFenceLanguage`: the
/// one it names, or plain text for a bare fence, so its header still shows
/// a badge and its code stays uncolored.
fn fence_language(lang: Option<&str>) -> String {
    lang.filter(|lang| !lang.trim().is_empty())
        .unwrap_or("text")
        .to_owned()
}

/// Takes a code fence out of the Markdown, for [`render`] to draw.
pub fn parse(node: &markdown_ast::Node, parse: &MarkdownParseContext<'_>) -> Option<MarkdownNode> {
    let markdown_ast::Node::Code(code) = node else {
        return None;
    };
    let lang = fence_language(code.lang.as_deref());
    let source = parse.node_source(node).unwrap_or_default().to_owned();
    let fence = Fence {
        command: runnable_command(&lang, &code.value, &source),
        lang: lang.into(),
        code: code.value.clone().into(),
    };
    Some(
        MarkdownNode::new(NAME, fence)
            .text(code.value.clone())
            .markdown(source),
    )
}

/// The code block `node` of the message `message`. `run` runs a shell
/// command in a terminal, given while the message has stopped streaming and
/// the thread has a folder to run it in. `find` marks the matches of find
/// in it.
pub fn render(
    message: &SharedString,
    node: &MarkdownNode,
    run: Option<RunCommand>,
    find: Option<&CodeFind>,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let start = node.source_range().map_or(0, |range| range.start);
    render_at(
        message,
        node,
        start,
        run,
        find,
        Extras::default(),
        window,
        cx,
    )
}

/// What a block drawn in place of another, such as a diagram's code, adds
/// to the header: a button before copy, and a short note after the badge.
#[derive(Default)]
pub(crate) struct Extras {
    pub action: Option<AnyElement>,
    pub note: Option<SharedString>,
}

/// The code block `node`, made by [`parse`], as [`render`] draws it, for a
/// block that starts at `start` in the message: a node that stands in for
/// another, such as a diagram's code, has no place of its own.
#[allow(clippy::too_many_arguments)]
pub(crate) fn render_at(
    message: &SharedString,
    node: &MarkdownNode,
    start: usize,
    run: Option<RunCommand>,
    find: Option<&CodeFind>,
    extras: Extras,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let Some(fence) = node.data::<Fence>() else {
        return div().into_any_element();
    };
    let key = (message.clone(), start);
    let wrap = !cx
        .try_global::<Unwrapped>()
        .is_some_and(|unwrapped| unwrapped.0.contains(&key));
    let strings = t(cx);
    let id = SharedString::from(format!("{message}-code-{start}"));
    let run = run.zip(fence.command.clone()).map(|(run, command)| {
        look::icon_button(
            SharedString::from(format!("{id}-run")),
            Lucide::Play,
            strings.run_in_terminal_tooltip,
        )
        .on_click(move |_, window, cx| run(command.clone(), window, cx))
        .into_any_element()
    });
    let wrap_button = look::icon_button(
        SharedString::from(format!("{id}-wrap")),
        Lucide::TextWrap,
        if wrap {
            strings.code_wrap_off_tooltip
        } else {
            strings.code_wrap_on_tooltip
        },
    )
    .selected(wrap)
    .on_click(move |_, window, cx| {
        let unwrapped = &mut cx.default_global::<Unwrapped>().0;
        if !unwrapped.remove(&key) {
            unwrapped.insert(key.clone());
        }
        window.refresh();
    })
    .into_any_element();
    let actions = [Some(wrap_button), run, extras.action]
        .into_iter()
        .flatten();
    let header = header(
        &id,
        &fence.lang,
        extras.note,
        actions,
        fence.code.clone(),
        cx,
    );

    let mut style = StyleRefinement::default()
        .bg(transparent_black())
        .border_0()
        .rounded_none()
        .pt(px(12.8))
        .pb(px(12.8))
        .px(px(14.4))
        .text_size(rems(0.8125))
        .line_height(relative(1.375));
    if !wrap {
        style = style.whitespace_nowrap();
    }
    // Empty actions keep the text view from drawing the language in the
    // code's corner; the header already shows it.
    let find = find.filter(|find| find.blocks.contains(&start));
    let body = match find {
        Some(find) => {
            let active = find
                .active
                .filter(|(block, _)| *block == start)
                .map(|(_, at)| at);
            let query = find.query.clone();
            let state = crate::find_marks::marked_state(
                SharedString::from(format!("{id}-find")),
                &fenced(fence),
                crate::find_marks::Marks {
                    query: &find.query,
                    active,
                    reveal: find.reveal.filter(|_| active.is_some()),
                },
                // The view shows the code as it is, so its matches are the
                // code's own, in order.
                |rendered| {
                    tern_conversation::find::occurrences(rendered.as_str(), &query)
                        .into_iter()
                        .map(Some)
                        .collect()
                },
                window,
                cx,
            );
            TextView::new(&state)
        }
        None => TextView::markdown(ElementId::Name(id.clone()), fenced(fence)),
    };
    let body = body
        .code_block_actions(|_, _, _| div())
        .selectable(true)
        .style(gpui_kit::component::text::TextViewStyle::default().code_block(style));

    frame(cx)
        .child(header)
        .child(
            div()
                .id(SharedString::from(format!("{id}-scroll")))
                .w_full()
                .map(|this| {
                    if wrap {
                        this.child(body)
                    } else {
                        // Unwrapped, the code is as wide as its longest line
                        // and scrolls sideways, as upstream's `pre`.
                        this.flex()
                            .flex_row()
                            .overflow_x_scroll()
                            .child(div().flex_none().min_w_full().child(body))
                    }
                }),
        )
        .into_any_element()
}

/// A code block's frame: the rounded surface its header and body sit on.
pub(crate) fn frame(cx: &App) -> Div {
    v_flex()
        .w_full()
        .overflow_hidden()
        .rounded(px(look::RADIUS_LG))
        .border_1()
        .border_color(look::code_border(cx))
        .bg(look::code_surface(cx))
        .text_color(cx.theme().foreground)
}

/// The row over a code block: the language's badge and `note` on the left,
/// `actions` and the button that copies `code` on the right. `id` names the
/// block.
pub(crate) fn header(
    id: &SharedString,
    lang: &str,
    note: Option<SharedString>,
    actions: impl IntoIterator<Item = AnyElement>,
    code: SharedString,
    cx: &App,
) -> Div {
    let note = note.map(|note| {
        div()
            .min_w_0()
            .truncate()
            .text_xs()
            .text_color(cx.theme().muted_foreground)
            .child(note)
    });
    h_flex()
        .h(px(HEADER_HEIGHT))
        .pt(px(6.))
        .pr(px(6.))
        .pl_3()
        .items_center()
        .justify_between()
        .gap_2()
        .child(
            h_flex()
                .min_w_0()
                .gap_2()
                .items_center()
                .child(badge(lang, cx))
                .children(note),
        )
        .child(
            h_flex()
                .flex_none()
                .gap_0p5()
                .children(actions)
                .child(CopyButton::new(
                    SharedString::from(format!("{id}-copy")),
                    t(cx).copy_code_tooltip,
                    code,
                )),
        )
}

/// The language's badge, upstream's language icon chip: its short name in a
/// small square.
fn badge(lang: &str, cx: &App) -> AnyElement {
    let Some(short) = short_name(lang) else {
        return div().into_any_element();
    };
    let theme = cx.theme();
    div()
        .flex()
        .items_center()
        .justify_center()
        .h(px(14.))
        .min_w(px(14.))
        .px(px(2.))
        .rounded(px(3.))
        .bg(theme.info.opacity(0.15))
        .text_color(theme.info)
        .text_size(px(8.))
        .line_height(px(14.))
        .font_weight(FontWeight::BOLD)
        .child(short)
        .into_any_element()
}

/// What a language's badge says: a known language's usual short name, or the
/// first letters of another, in capitals.
fn short_name(lang: &str) -> Option<SharedString> {
    let lang = lang.trim().to_ascii_lowercase();
    if lang.is_empty() {
        return None;
    }
    let short = match lang.as_str() {
        "typescript" | "ts" => "TS",
        "tsx" => "TSX",
        "javascript" | "js" | "mjs" | "cjs" => "JS",
        "jsx" => "JSX",
        "python" | "py" => "PY",
        "rust" | "rs" => "RS",
        "bash" | "sh" | "shell" | "zsh" | "console" => "SH",
        "swift" => "SW",
        "go" | "golang" => "GO",
        "json" | "jsonc" => "{}",
        "yaml" | "yml" => "YML",
        "toml" => "TOML",
        "html" => "HTML",
        "css" => "CSS",
        "diff" | "patch" => "DIFF",
        "markdown" | "md" => "MD",
        "text" | "plaintext" | "txt" => "TXT",
        other => {
            return Some(
                other
                    .chars()
                    .take(3)
                    .collect::<String>()
                    .to_uppercase()
                    .into(),
            );
        }
    };
    Some(short.into())
}

/// The command a code block's run button runs, as upstream's
/// `MarkdownCodeBlock` decides: a closed fence of a shell language holding
/// one line, trimmed, that does not go on to another line. Control and
/// invisible format characters, such as bidi overrides and zero-width
/// spaces, could make the command the terminal gets differ from the one on
/// screen, so a block with any of them has no run button.
fn runnable_command(lang: &str, code: &str, source: &str) -> Option<String> {
    if !matches!(
        lang,
        "sh" | "bash" | "zsh" | "fish" | "shell" | "powershell" | "pwsh"
    ) || !is_closed(source, code)
        || code.chars().any(|c| c.is_control() || is_format(c))
    {
        return None;
    }
    let command = code.trim();
    (!command.is_empty() && !command.ends_with('\\')).then(|| command.to_owned())
}

/// Whether the fence's source ends with a fence that closes it, as
/// upstream's `isClosedCodeFence`: one of the same character, at least as
/// long, on a line after the code's. A message still streaming has none.
pub(crate) fn is_closed(source: &str, code: &str) -> bool {
    // A fence line's character, its length, and whether only blanks follow.
    let fence = |line: &str| {
        let line = line.trim_start_matches([' ', '\t', '>']);
        let mark = line.chars().next().filter(|c| matches!(c, '`' | '~'))?;
        let run = line.chars().take_while(|c| *c == mark).count();
        let bare = line[run..].trim_end_matches([' ', '\t', '\r']).is_empty();
        (run >= 3).then_some((mark, run, bare))
    };
    let lines: Vec<&str> = source.trim_end_matches('\r').lines().collect();
    let (Some(first), Some(last)) = (lines.first(), lines.last()) else {
        return false;
    };
    let (Some((open, open_run, _)), Some((close, close_run, bare))) = (fence(first), fence(last))
    else {
        return false;
    };
    open == close && close_run >= open_run && bare && lines.len() >= code.lines().count().max(1) + 2
}

/// Whether `c` is an invisible format character, Unicode's `Cf`.
fn is_format(c: char) -> bool {
    matches!(
        c,
        '\u{AD}'
            | '\u{600}'..='\u{605}'
            | '\u{61C}'
            | '\u{6DD}'
            | '\u{70F}'
            | '\u{890}'..='\u{891}'
            | '\u{8E2}'
            | '\u{180E}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'..='\u{2064}'
            | '\u{2066}'..='\u{206F}'
            | '\u{FEFF}'
            | '\u{FFF9}'..='\u{FFFB}'
            | '\u{110BD}'
            | '\u{110CD}'
            | '\u{13430}'..='\u{1343F}'
            | '\u{1BCA0}'..='\u{1BCA3}'
            | '\u{1D173}'..='\u{1D17A}'
            | '\u{E0001}'
            | '\u{E0020}'..='\u{E007F}'
    )
}

/// `fence` as Markdown again, for the text view that colors its code. The
/// fence is longer than any run of backticks in the code, so the code cannot
/// close it.
fn fenced(fence: &Fence) -> SharedString {
    let longest = fence
        .code
        .split(|c| c != '`')
        .map(str::len)
        .max()
        .unwrap_or(0);
    let ticks = "`".repeat(longest.max(2) + 1);
    format!("{ticks}{}\n{}\n{ticks}", fence.lang, fence.code).into()
}

#[cfg(test)]
mod tests {
    use super::{fence_language, runnable_command, short_name};

    fn command(lang: &str, code: &str, source: &str) -> Option<String> {
        runnable_command(lang, code, source)
    }

    #[test]
    fn a_closed_shell_fence_runs_its_trimmed_command() {
        assert_eq!(
            command("bash", "  ls -la  ", "```bash\n  ls -la  \n```"),
            Some("ls -la".to_owned())
        );
        assert_eq!(
            command("zsh", "pwd", "~~~~zsh\npwd\n~~~~~  "),
            Some("pwd".to_owned())
        );
    }

    #[test]
    fn other_languages_have_no_run_button() {
        assert_eq!(command("rust", "ls", "```rust\nls\n```"), None);
        assert_eq!(command("console", "ls", "```console\nls\n```"), None);
        assert_eq!(command("", "ls", "```\nls\n```"), None);
    }

    #[test]
    fn a_fence_still_streaming_has_no_run_button() {
        assert_eq!(command("sh", "ls", "```sh\nls"), None);
        assert_eq!(command("sh", "ls", "```sh\nls\n``"), None);
        assert_eq!(command("sh", "ls", "````sh\nls\n```"), None);
        assert_eq!(command("sh", "ls", "```sh\nls\n~~~"), None);
        assert_eq!(command("sh", "ls", "```sh\nls\n``` x"), None);
    }

    #[test]
    fn only_a_single_plain_line_runs() {
        assert_eq!(command("sh", "ls\npwd", "```sh\nls\npwd\n```"), None);
        assert_eq!(command("sh", "ls \\", "```sh\nls \\\n```"), None);
        assert_eq!(command("sh", "   ", "```sh\n   \n```"), None);
        assert_eq!(command("sh", "rm\tx", "```sh\nrm\tx\n```"), None);
        assert_eq!(
            command("sh", "echo \u{202E}hi", "```sh\necho \u{202E}hi\n```"),
            None
        );
        assert_eq!(command("sh", "ls\u{200B}", "```sh\nls\u{200B}\n```"), None);
    }

    #[test]
    fn plain_text_fences_show_txt() {
        for lang in ["text", "plaintext", "txt", "Text"] {
            assert_eq!(short_name(lang).as_deref(), Some("TXT"));
        }
    }

    #[test]
    fn a_bare_fence_is_plain_text_with_no_run_button() {
        for lang in [None, Some(""), Some("  ")] {
            let lang = fence_language(lang);
            assert_eq!(lang, "text");
            assert_eq!(short_name(&lang).as_deref(), Some("TXT"));
            assert_eq!(command(&lang, "ls", "```\nls\n```"), None);
        }
        assert_eq!(fence_language(Some("bash")), "bash");
    }
}
