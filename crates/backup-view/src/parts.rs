//! What both halves of the section draw: their headings, the parts to check,
//! lists of paths, what opens a folded one, and problems.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::*;
use gpui_kit::*;
use tern_backup::{Part, size};
use tern_protocol::backup::BackupSize;
use tern_ui::look::{self, Lucide};

use crate::text::t;
use crate::{BackupView, Fold, Problem};

/// A half's title and what it does.
pub(crate) fn heading(title: &'static str, help: &'static str, cx: &App) -> Div {
    v_flex()
        .w_full()
        .gap_1()
        .pb_2()
        .child(div().text_sm().font_medium().child(title))
        .child(muted(cx).child(look::with_code(help, cx)))
}

pub(crate) fn muted(cx: &App) -> Div {
    div().text_xs().text_color(cx.theme().muted_foreground)
}

pub(crate) fn mono(cx: &App) -> Div {
    div()
        .min_w_0()
        .text_xs()
        .font_family(cx.theme().mono_font_family.clone())
}

/// The parts with a checkbox each, a heading over the CLIs'. `choose` keeps
/// what the user checks.
pub(crate) fn list(
    side: &'static str,
    parts: Vec<(Part, BackupSize)>,
    checked: impl Fn(Part) -> bool,
    enabled: bool,
    choose: fn(&mut BackupView, Part, bool, &mut Context<BackupView>),
    cx: &mut Context<BackupView>,
) -> Div {
    let t = t(cx);
    let (own, agents): (Vec<_>, Vec<_>) =
        (parts.into_iter()).partition(|(part, _)| matches!(part, Part::Section(_)));
    let border = cx.theme().border;
    let mut rows = |parts: Vec<(Part, BackupSize)>| {
        let rows: Vec<AnyElement> = parts
            .into_iter()
            .map(|(part, size)| row(side, part, size, checked(part), enabled, choose, cx))
            .collect();
        v_flex()
            .w_full()
            .border_t_1()
            .border_color(border)
            .children(rows)
    };
    let own = rows(own);
    let agents = (!agents.is_empty()).then(|| rows(agents));
    v_flex().w_full().child(own).children(agents.map(|agents| {
        v_flex()
            .w_full()
            .pt_4()
            .child(heading(t.agents, t.agents_help, cx))
            .child(agents)
    }))
}

fn row(
    side: &'static str,
    part: Part,
    held: BackupSize,
    checked: bool,
    enabled: bool,
    choose: fn(&mut BackupView, Part, bool, &mut Context<BackupView>),
    cx: &mut Context<BackupView>,
) -> AnyElement {
    let [name, help] = t(cx).part(part);
    let id = SharedString::from(format!("backup-{side}-{part:?}"));
    let view = cx.weak_entity();
    let checkbox = Checkbox::new(id)
        .label(name)
        .checked(checked)
        .disabled(!enabled)
        .on_click(move |checked, _, cx| {
            let _ = view.update(cx, |view, cx| choose(view, part, *checked, cx));
        });
    h_flex()
        .w_full()
        .gap_6()
        .py_2p5()
        .border_b_1()
        .border_color(cx.theme().border)
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap_0p5()
                .child(checkbox)
                // Under the label, past the box and its gap.
                .child(muted(cx).pl_6().child(look::with_code(help, cx))),
        )
        .child(muted(cx).flex_none().child(size(held.bytes)))
        .into_any_element()
}

impl BackupView {
    /// `label` on the line that opens `list` below it, and folds it again.
    pub(crate) fn render_fold<E: IntoElement>(
        &self,
        fold: Fold,
        label: String,
        list: impl FnOnce(&mut Context<Self>) -> E,
        cx: &mut Context<Self>,
    ) -> Div {
        let open = self.unfolded.contains(&fold);
        v_flex()
            .w_full()
            .gap_2()
            .child(toggle(fold, open, label, cx))
            .children(open.then(|| list(cx)))
    }
}

pub(crate) fn toggle(fold: Fold, open: bool, label: String, cx: &mut Context<BackupView>) -> Div {
    // The button's own padding would push its arrow in from the text above.
    h_flex().ml(px(-5.)).child(
        Button::new(SharedString::from(format!("backup-{fold:?}")))
            .ghost()
            .xsmall()
            .icon(if open {
                Lucide::ChevronDown
            } else {
                Lucide::ChevronRight
            })
            .label(label)
            .on_click(cx.listener(move |this, _, _, cx| this.toggle(fold, cx))),
    )
}

/// Paths or commands, one to a line.
pub(crate) fn lines(lines: &[String], cx: &App) -> Div {
    let theme = cx.theme();
    v_flex()
        .w_full()
        .gap_1()
        .px_3()
        .py_2()
        .rounded(theme.radius)
        .border_1()
        .border_color(look::code_border(cx))
        .bg(look::code_surface(cx))
        .children(lines.iter().map(|line| mono(cx).child(line.clone())))
}

pub(crate) fn problem(problem: &Problem, cx: &App) -> AnyElement {
    let (what, about) = problem.said(t(cx));
    v_flex()
        .w_full()
        .gap_1()
        .text_xs()
        .child(div().text_color(cx.theme().danger).child(what))
        .children(about.map(|about| muted(cx).child(about)))
        .into_any_element()
}
