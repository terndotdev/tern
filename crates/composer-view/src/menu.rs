//! The menu typing `@`, `/` or `$` opens over the composer: the project's
//! files to mention, the commands to run, or the skills to use, anchored to
//! the composer card as `docs/ui.md` places a popover. The thread view keeps
//! the trigger, the rows, the highlight and the files found, and takes a
//! row; it gives them through [`Host`].

use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_composer::composer_menu::{CommandAction, CommandItem, Trigger, TriggerKind};
use tern_core::file_picker::FileMatch;
use tern_ui::look::{self, Lucide};

use crate::text::t;

/// A row of the open menu.
pub enum Row {
    File(FileMatch),
    Command(CommandItem),
}

/// The view the menu shows in: it takes a row and says why the file list
/// is empty.
pub trait Host: Sized + 'static {
    /// What choosing `row` for `trigger` does.
    fn choose(&mut self, trigger: Trigger, row: Row, window: &mut Window, cx: &mut Context<Self>);

    /// Why the file list for `trigger` is empty.
    fn files_empty_text(&self, trigger: &Trigger, cx: &App) -> SharedString;
}

/// The menu above the composer card for `trigger`: `rows` with the one at
/// `highlighted` lit, or why there are none, scrolled by `scroll`.
pub fn menu<V: Host>(
    view: &V,
    trigger: &Trigger,
    rows: Vec<Row>,
    highlighted: usize,
    scroll: &ScrollHandle,
    cx: &mut Context<V>,
) -> AnyElement {
    let t = t(cx);
    let theme = cx.theme();
    let empty = rows.is_empty().then(|| {
        let text: SharedString = match trigger.kind {
            TriggerKind::Command => t.no_matching_commands.into(),
            TriggerKind::Skill => t.no_matching_skills.into(),
            TriggerKind::Path => view.files_empty_text(trigger, cx),
        };
        div()
            .px_2()
            .py_1p5()
            .text_xs()
            .text_color(theme.muted_foreground)
            .child(text)
    });
    let items = rows.into_iter().enumerate().map(|(index, row)| {
        let selected = index == highlighted;
        let line = h_flex()
            .id(("composer-menu-row", index))
            .min_h(px(28.))
            .gap_2()
            .px_2()
            .py_1()
            .rounded(cx.theme().radius)
            .text_sm()
            .cursor_pointer()
            .when(selected, |this| this.bg(cx.theme().accent))
            .when(!selected, |this| {
                this.hover(|this| this.bg(look::hover_fill(cx)))
            });
        let line = match &row {
            Row::File(file) => line
                .child(
                    Icon::new(Lucide::File)
                        .size_3p5()
                        .flex_none()
                        .text_color(cx.theme().muted_foreground),
                )
                .child(div().flex_none().child(file.name.clone()))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child(file.folder.clone()),
                ),
            Row::Command(item) => line
                .child(
                    Icon::new(match item.action {
                        CommandAction::Skill(_) => Lucide::Sparkles,
                        _ => Lucide::SquareSlash,
                    })
                    .size_3p5()
                    .flex_none()
                    .text_color(cx.theme().muted_foreground),
                )
                .child(div().flex_none().child(item.label.clone()))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child(
                            item.description
                                .clone()
                                .unwrap_or_else(|| t.provider_command.to_owned()),
                        ),
                ),
        };
        let trigger = trigger.clone();
        let row = std::cell::Cell::new(Some(row));
        line.on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
            .on_click(cx.listener(move |this: &mut V, _, window, cx| {
                if let Some(row) = row.take() {
                    this.choose(trigger.clone(), row, window, cx);
                }
            }))
    });
    let theme = cx.theme();
    div()
        .absolute()
        .left_0()
        .right_0()
        .bottom_full()
        .mb_1()
        .child(
            v_flex()
                .id("composer-menu")
                .occlude()
                .max_h(px(300.))
                .overflow_y_scroll()
                .track_scroll(scroll)
                .p_1()
                .gap_0p5()
                .rounded(px(look::RADIUS_LG))
                .border_1()
                .border_color(theme.border)
                .bg(theme.popover)
                .text_color(theme.popover_foreground)
                .shadow_md()
                .children(items)
                .children(empty),
        )
        .into_any_element()
}
