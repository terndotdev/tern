//! How markdown looks wherever tern draws it as the conversation does, as
//! upstream's `.chat-markdown` (`index.css`): the conversation's answers
//! and a markdown file's preview, which upstream draws with the same
//! `ChatMarkdown`, and the preview of a code block that holds Markdown.

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::*;

/// Base's text view style written out whole, as Component's theme gives it,
/// with the body text in `foreground`: tables with only a rule between rows
/// under a semibold header, inline code on the text color at 10%, and
/// headings as upstream's `.chat-markdown h1` to `h6`.
///
/// Component's text view keeps the theme's foreground once it is given a
/// style of its own, whatever the color around it, so the style is whole.
pub fn chat_style(foreground: Hsla, cx: &App) -> base::text::TextViewStyle {
    let theme = cx.theme();
    let radius = theme.semantic_tokens().radius.md;
    let (heading, muted) = (theme.foreground, theme.muted_foreground);
    base::text::TextViewStyle::default()
        .with_foreground(foreground)
        .with_muted_foreground(theme.muted_foreground)
        .with_link(theme.link)
        .with_selection(theme.selection)
        .with_code_background(theme.muted)
        .with_border(theme.border)
        .with_paragraph_gap(gpui_kit::component::text::TextViewStyle::default().paragraph_gap)
        .with_code_block(StyleRefinement::default().rounded(radius))
        .with_table(
            StyleRefinement::default()
                .rounded(radius)
                .border_0()
                .bg(transparent_black()),
        )
        .with_table_head(
            StyleRefinement::default()
                .bg(transparent_black())
                .text_color(theme.foreground)
                .font_weight(FontWeight::SEMIBOLD),
        )
        .with_table_cell(
            StyleRefinement::default()
                .pl_0()
                .pr_3()
                .border_color(transparent_black()),
        )
        .with_table_row_hover(theme.table_hover)
        .with_inline_code(HighlightStyle {
            background_color: Some(theme.foreground.opacity(0.1)),
            ..HighlightStyle::default()
        })
        .with_heading(move |level| {
            // 1.25rem, 1.125rem, 1rem, then 0.875rem, semibold at 1.3, in
            // the full foreground (h6 muted).
            let size = match level {
                1 => rems(1.25),
                2 => rems(1.125),
                3 => rems(1.),
                _ => rems(0.875),
            };
            StyleRefinement::default()
                .text_size(size)
                .font_weight(FontWeight::SEMIBOLD)
                .line_height(relative(1.3))
                .text_color(if level == 6 { muted } else { heading })
        })
        .with_dark(theme.is_dark())
}
