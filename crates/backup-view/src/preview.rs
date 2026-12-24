//! The dialog an opened backup file shows in: what it holds and what it would
//! change here, between a title and buttons that stay in place, and the
//! question before it does.

use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::dialog::DialogFooter;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::*;
use gpui_kit::*;
use tern_backup::{Import, Part, Project};
use tern_core::timestamps;
use tern_protocol::backup::{BackupErrorReason, BackupPreview, BackupSection};
use tern_ui::look::Lucide;
use tern_ui::surfaces;

use crate::parts::{heading, lines, list, mono, muted, problem, toggle};
use crate::text::t;
use crate::{BackupView, Fold, Opened};

/// How many files outside of tern show before the user asks for all.
const FEW: usize = 3;
/// Wide enough for a project's folder beside its button, `max-w-2xl`.
const WIDTH: f32 = 672.;

/// Opens the dialog on the file `view` opened last. The × in its corner,
/// Escape and a click beside it all drop the file.
pub(crate) fn show(view: Entity<BackupView>, window: &mut Window, cx: &mut App) {
    window.open_dialog(cx, move |dialog, window, cx| {
        let (dropped, asked) = (view.clone(), view.clone());
        view.update(cx, |view, cx| {
            let Some(opened) = &view.opened else {
                return dialog;
            };
            let waits = view.waits_for(&opened.import, cx);
            let ready = waits.is_none() && !opened.preparing;
            let closes = !opened.preparing;
            surfaces::dialog(
                dialog,
                title(opened, cx),
                view.render_opened(opened, window, cx),
                cx,
            )
            .w(px(WIDTH))
            .footer(footer(opened, waits, cx))
            .keyboard(closes)
            .overlay_closable(closes)
            .close_button(closes)
            .on_cancel(move |_, _, cx| {
                dropped.update(cx, |view, cx| view.drop_opened(cx));
                true
            })
            .on_ok(move |_, window, cx| {
                if ready {
                    confirm(asked.clone(), window, cx);
                }
                false
            })
        })
    });
}

/// Asks before tern restarts into what the file holds. The dialog stays
/// under the question, so the user can go back to it.
fn confirm(view: Entity<BackupView>, window: &mut Window, cx: &mut App) {
    window.open_alert_dialog(cx, move |alert, _, cx| {
        let (view, t) = (view.clone(), t(cx));
        surfaces::alert(alert, cx)
            .title(t.confirm_title)
            .description(t.confirm_body)
            .ok_text(t.confirm)
            .cancel_text(t.cancel)
            .ok_variant(ButtonVariant::Primary)
            .show_cancel(true)
            .on_ok(move |_, window, cx| {
                view.update(cx, |view, cx| view.take_in(window, cx));
                true
            })
    });
}

/// The file's name, where it comes from and how much it holds.
fn title(opened: &Opened, cx: &App) -> Div {
    let t = t(cx);
    let BackupPreview {
        created_at,
        tern_version,
        incoming,
        ..
    } = opened.import.preview();
    let at = timestamps::day_aware_now(created_at, tern_ui::text::locale(cx));
    let made = (t.made)(at.as_deref().unwrap_or(created_at), tern_version);
    let holds = (incoming.projects + incoming.threads > 0)
        .then(|| (t.holds)(incoming.projects, incoming.threads));
    v_flex()
        .w_full()
        .gap_1()
        // The × is beside it.
        .pr_6()
        .child(div().truncate().child(opened.name.clone()))
        .children(
            [Some(made), holds]
                .into_iter()
                .flatten()
                .map(|line| muted(cx).font_normal().child(line)),
        )
}

/// The buttons beside what the user has yet to do, under why the last try
/// failed.
fn footer(opened: &Opened, waits: Option<&'static str>, cx: &mut Context<BackupView>) -> Div {
    let t = t(cx);
    let preparing = opened.preparing;
    let blocked = waits.is_some() || preparing;
    let failed = opened.problem.as_ref().map(|failed| {
        div()
            .id("backup-problem")
            .max_h(px(96.))
            .overflow_y_scroll()
            .child(problem(failed, cx))
    });
    let waits = div()
        .flex_1()
        .min_w_0()
        .text_xs()
        .text_color(cx.theme().warning)
        .children(waits.filter(|_| !preparing));
    let cancel = Button::new("backup-close")
        .outline()
        .label(t.cancel)
        .disabled(preparing)
        .on_click(cx.listener(|this, _, window, cx| {
            this.drop_opened(cx);
            window.close_dialog(cx);
        }));
    let import = Button::new("backup-import")
        .primary()
        .label(if preparing {
            t.preparing
        } else {
            t.import_button
        })
        .loading(preparing)
        .disabled(blocked)
        .on_click(cx.listener(|_, _, window, cx| confirm(cx.entity(), window, cx)));
    let buttons = DialogFooter::new().flex_none().child(cancel).child(import);
    let row = h_flex().w_full().gap_3().child(waits).child(buttons);
    v_flex().w_full().gap_3().children(failed).child(row)
}

impl BackupView {
    /// What the import waits for, which may be out of sight in what scrolls.
    fn waits_for(&self, import: &Import, cx: &App) -> Option<&'static str> {
        let t = t(cx);
        if !self.app.connected(cx) {
            Some(t.connect)
        } else if !import.replaces().is_empty() && !import.agreed() {
            Some(t.agree_first)
        } else {
            let nothing = import.input().is_none();
            nothing.then(|| (t.reasons)(BackupErrorReason::Nothing))
        }
    }

    /// What the file holds and what it would change, which scrolls between
    /// the title and the buttons.
    fn render_opened(&self, opened: &Opened, window: &Window, cx: &mut Context<Self>) -> Div {
        let (import, preparing) = (&opened.import, opened.preparing);
        let preview = import.preview();
        let sections =
            (preview.sections.iter()).map(|size| (Part::Section(size.section), size.size));
        let agents = (preview.agents.iter()).map(|agent| (Part::Agent(agent.agent), agent.size));
        let parts = sections.chain(agents).collect();
        let chosen = import.chosen();
        let body = v_flex()
            .w_full()
            .gap_5()
            .px_4()
            .pb_4()
            .child(
                list(
                    "import",
                    parts,
                    |part| chosen.has(part),
                    !preparing,
                    |this, part, on, cx| this.change_import(|import| import.choose(part, on), cx),
                    cx,
                )
                // The line over what scrolls stands for its own.
                .mt(px(-1.)),
            )
            .children(home(import, cx))
            .children(self.render_projects(import, preparing, cx))
            .child(self.render_changes(import, cx))
            .children(self.render_replaces(import, preparing, cx));
        div()
            .relative()
            // From edge to edge of the dialog, past its padding.
            .mx(px(-16.))
            .border_y_1()
            .border_color(cx.theme().border)
            .child(
                div()
                    .id("backup-preview")
                    .max_h(window.viewport_size().height * 0.65)
                    .overflow_y_scroll()
                    .track_scroll(&opened.scroll)
                    .child(body),
            )
            .vertical_scrollbar(&opened.scroll)
    }

    /// The projects the user is asked about, over a fold of the ones whose
    /// folders are here. Each has a way to choose another folder.
    fn render_projects(
        &self,
        import: &Import,
        preparing: bool,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let t = t(cx);
        if !import.chosen().has(Part::Section(BackupSection::Chats)) {
            return None;
        }
        let (asked, found): (Vec<_>, Vec<_>) =
            (import.projects().into_iter().enumerate()).partition(|(_, project)| project.asks);
        if asked.is_empty() && found.is_empty() {
            return None;
        }
        let asked = (!asked.is_empty()).then(|| {
            v_flex()
                .w_full()
                .child(heading(t.projects, t.projects_help, cx))
                .child(project_rows(asked, preparing, cx))
        });
        let found = (!found.is_empty()).then(|| {
            let label = (t.projects_found)(found.len());
            let rows = |cx: &mut Context<Self>| project_rows(found, preparing, cx);
            self.render_fold(Fold::Found, label, rows, cx)
        });
        Some(
            v_flex()
                .w_full()
                .gap_2()
                .children(asked)
                .children(found)
                .into_any_element(),
        )
    }

    /// What else changes: where the data here goes, what arrives turned off,
    /// and what the user has to enter or may look at, folded.
    fn render_changes(&self, import: &Import, cx: &mut Context<Self>) -> AnyElement {
        let t = t(cx);
        let preview = import.preview();
        let has = |section| import.chosen().has(Part::Section(section));
        let chats = has(BackupSection::Chats);
        let settings = has(BackupSection::App) || has(BackupSection::Server);
        let here = &preview.here;
        let facts = [
            (chats && here.projects + here.threads > 0)
                .then(|| (t.here)(here.projects, here.threads)),
            settings.then(|| t.here_settings.to_owned()),
            (chats && preview.turned_off > 0).then(|| (t.turned_off)(preview.turned_off)),
            settings.then(|| t.sign_in.to_owned()),
        ];
        let facts: Vec<_> = facts.into_iter().flatten().collect();
        let mut folded = |fold, label: fn(usize) -> String, listed: &[String]| {
            (!listed.is_empty())
                .then(|| self.render_fold(fold, label(listed.len()), |cx| lines(listed, cx), cx))
        };
        let enter_again = folded(Fold::EnterAgain, t.enter_again, &preview.credentials);
        let commands = folded(Fold::Commands, t.commands, &preview.commands);
        v_flex()
            .w_full()
            .gap_2()
            .children((!facts.is_empty()).then(|| {
                v_flex()
                    .w_full()
                    .gap_1()
                    .child(div().text_sm().font_medium().child(t.after))
                    .children(facts.into_iter().map(|fact| muted(cx).child(fact)))
            }))
            .children(enter_again)
            .children(commands)
            .into_any_element()
    }

    /// The files outside of tern it replaces, which the user has to agree to:
    /// how many, the first few, and all once asked for.
    fn render_replaces(
        &self,
        import: &Import,
        preparing: bool,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let t = t(cx);
        let replaced: Vec<String> = import.replaces().into_iter().map(str::to_owned).collect();
        if replaced.is_empty() {
            return None;
        }
        let all = self.unfolded.contains(&Fold::Replaces);
        let few = &replaced[..replaced.len().min(FEW)];
        let more = replaced.len() - few.len();
        let fold = (more > 0).then(|| {
            let label = if all {
                t.show_less.to_owned()
            } else {
                (t.show_more)(more)
            };
            toggle(Fold::Replaces, all, label, cx)
        });
        let view = cx.weak_entity();
        Some(
            v_flex()
                .w_full()
                .gap_2()
                .child(
                    h_flex()
                        .gap_2()
                        .text_sm()
                        .font_medium()
                        .child(
                            Icon::new(Lucide::TriangleAlert)
                                .size_4()
                                .text_color(cx.theme().warning),
                        )
                        .child((t.replaces)(replaced.len())),
                )
                .child(lines(if all { &replaced } else { few }, cx))
                .children(fold)
                .child(muted(cx).child(t.replaces_help))
                .child(
                    Checkbox::new("backup-agree")
                        .label(t.agree)
                        .checked(import.agreed())
                        .disabled(preparing)
                        .on_click(move |agreed, _, cx| {
                            let _ = view.update(cx, |view, cx| {
                                view.change_import(|import| import.agree(*agreed), cx)
                            });
                        }),
                )
                .into_any_element(),
        )
    }
}

/// The home folder there and here, when they differ.
fn home(import: &Import, cx: &App) -> Option<AnyElement> {
    let preview = import.preview();
    (preview.home_from != preview.home_to).then(|| {
        h_flex()
            .w_full()
            .flex_wrap()
            .gap_2()
            .child(div().flex_none().text_sm().font_medium().child(t(cx).home))
            .child(mono(cx).child(preview.home_from.clone()))
            .child(
                Icon::new(Lucide::ArrowRight)
                    .size_3()
                    .flex_none()
                    .text_color(cx.theme().muted_foreground),
            )
            .child(mono(cx).child(preview.home_to.clone()))
            .into_any_element()
    })
}

/// A row for each project. The number is the project's place in the file.
fn project_rows(
    projects: Vec<(usize, Project)>,
    preparing: bool,
    cx: &mut Context<BackupView>,
) -> Div {
    let rows = (projects.into_iter())
        .map(|(index, project)| project_row(index, project, preparing, cx))
        .collect::<Vec<_>>();
    v_flex()
        .w_full()
        .border_t_1()
        .border_color(cx.theme().border)
        .children(rows)
}

fn project_row(
    index: usize,
    project: Project,
    preparing: bool,
    cx: &mut Context<BackupView>,
) -> AnyElement {
    let t = t(cx);
    let theme = cx.theme();
    let from = project.from;
    let missing = (!project.exists).then(|| {
        div()
            .flex_none()
            .text_xs()
            .text_color(theme.warning)
            .child(t.project_missing)
    });
    h_flex()
        .w_full()
        .flex_none()
        .gap_3()
        .py_2()
        .border_b_1()
        .border_color(theme.border)
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap_0p5()
                .child(div().text_sm().truncate().child(project.title))
                .child(
                    mono(cx)
                        .truncate()
                        .text_color(theme.muted_foreground)
                        .child(project.to),
                ),
        )
        .children(missing)
        .child(
            Button::new(("backup-project", index))
                .outline()
                .xsmall()
                .label(t.choose_folder)
                .disabled(preparing)
                .on_click(cx.listener(move |this, _, _, cx| this.choose_folder(from.clone(), cx))),
        )
        .into_any_element()
}
