//! The Pull Requests page, in place of the conversation: the pull requests
//! of every project in the workspace, as upstream's `PullRequestsPage`. A
//! search field and menus over the list, the rows in groups, and a click
//! opens a row's detail beside the list.

use std::collections::BTreeSet;
use std::time::Duration;

use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::PopupMenuItem;
use gpui_kit::component::*;
use gpui_kit::*;
use tern_listings::pulls::{self, Group, Pulls, PullsQuery, Sort};
use tern_listings::query;
use tern_listings::read::{self, Problem, Reads, ViewMode};
use tern_protocol::pull_request::PullRequestRef;
use tern_protocol::pull_request_list::{
    ListProjectError, PULL_REQUESTS_DETAIL, PULL_REQUESTS_LIST, PULL_REQUESTS_LIST_STATS,
    PullRequestDetail, PullRequestInvolvement, PullRequestListEntry, PullRequestListResult,
    PullRequestListState, PullRequestListStatsInput, PullRequestListStatsResult,
};

use crate::common::{self, LIST_WIDTH};
use crate::glyph;
use crate::host;
use crate::pull_detail;
use crate::text::{Text, t};

/// How long the search waits for typing to stop before it reads.
const SETTLE: Duration = Duration::from_millis(350);

/// A pull request's detail, read when its row is picked.
pub(crate) enum Detail {
    Loading,
    Loaded(Box<PullRequestDetail>),
    Failed(String),
}

pub struct PullRequestsPage {
    focus: FocusHandle,
    search: Entity<InputState>,
    query: PullsQuery,
    pulls: Pulls,
    reads: Reads,
    /// Why the last read gave nothing new; the rows of an earlier one stay.
    problem: Option<Problem>,
    /// The projects the shown list could not read, and why.
    errors: Vec<ListProjectError>,
    selected: Option<pulls::Key>,
    detail: Option<(pulls::Key, Detail)>,
    _read: Option<Task<()>>,
    _stats: Option<Task<()>>,
    _detail: Option<Task<()>>,
    _settle: Option<Task<()>>,
    _search: Subscription,
}

impl PullRequestsPage {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search =
            cx.new(|cx| InputState::new(window, cx).placeholder(t(cx).search_pull_requests));
        let subscription = cx.subscribe(&search, |this, _, event, cx| {
            if let InputEvent::Change = event {
                this.search_changed(cx);
            }
        });
        let mut page = Self {
            focus: cx.focus_handle(),
            search,
            query: PullsQuery::default(),
            pulls: Pulls::default(),
            reads: Reads::default(),
            problem: None,
            errors: Vec::new(),
            selected: None,
            detail: None,
            _read: None,
            _stats: None,
            _detail: None,
            _settle: None,
            _search: subscription,
        };
        page.reads.start(false);
        page.read_soon(cx);
        page
    }

    pub fn focus_handle(&self) -> &FocusHandle {
        &self.focus
    }

    /// Reads again from the first page, as the page does when it opens.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        self.read_soon(cx);
    }

    /// Reads on the app's next turn rather than now: the app opens and
    /// refreshes a page while it updates the workspace, which the host reads
    /// for the server, and reading an entity while it updates panics.
    fn read_soon(&mut self, cx: &mut Context<Self>) {
        let page = cx.weak_entity();
        cx.defer(move |cx| {
            let _ = page.update(cx, |page, cx| page.read(false, cx));
        });
    }

    fn search_changed(&mut self, cx: &mut Context<Self>) {
        let typed = self.search.read(cx).value().to_string();
        if typed == self.query.search {
            return;
        }
        self.query.search = typed;
        self._settle = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SETTLE).await;
            let _ = this.update(cx, |this, cx| this.read(false, cx));
        }));
    }

    fn set_query(&mut self, change: impl FnOnce(&mut PullsQuery), cx: &mut Context<Self>) {
        let before = self.query.clone();
        change(&mut self.query);
        if self.query == before {
            return;
        }
        let reread = PullsQuery {
            sort: before.sort,
            mode: before.mode,
            ..self.query.clone()
        } != before;
        if reread {
            self.read(false, cx);
        }
        cx.notify();
    }

    fn set_search(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        self.search
            .update(cx, |input, cx| input.set_value(text, window, cx));
    }

    /// Reads the list: the first page, or the next one after what is shown.
    fn read(&mut self, more: bool, cx: &mut Context<Self>) {
        let cursors = more
            .then(|| self.pulls.result.as_ref().map(|r| r.next_cursors.clone()))
            .flatten()
            .filter(|cursors| !cursors.is_empty());
        if more && cursors.is_none() {
            return;
        }
        let id = self.reads.start(more);
        #[cfg(debug_assertions)]
        if host::fake(cx) {
            self.reads.finish(id);
            self.problem = None;
            self.errors.clear();
            let fake = tern_listings::testing::pull_requests_for(&self.query.input(cursors));
            self.pulls.take(fake, more);
            let asked = self.pulls.stats_wanted();
            self.pulls.take_stats(
                &asked,
                tern_listings::testing::stats(&[(640, 412, 87), (633, 1210, 340), (41, 12, 3)]),
            );
            cx.notify();
            return;
        }
        let Some(backend) = host::backend(cx) else {
            self.reads.finish(id);
            self.problem = Some(Problem::Offline);
            cx.notify();
            return;
        };
        let answer =
            backend.call::<_, PullRequestListResult>(PULL_REQUESTS_LIST, self.query.input(cursors));
        self._read = Some(cx.spawn(async move |this, cx| {
            let answer = answer.await;
            let _ = this.update(cx, |this, cx| {
                if !this.reads.finish(id) {
                    return;
                }
                match answer {
                    Ok(Ok(mut result)) => {
                        this.problem = None;
                        let errors = std::mem::take(&mut result.errors);
                        if !more {
                            this.errors.clear();
                        }
                        this.errors.extend(errors);
                        this.pulls.take(result, more);
                        this.read_stats(cx);
                    }
                    Ok(Err(error)) => this.problem = Some(Problem::of(&error)),
                    Err(_) => this.problem = Some(Problem::Offline),
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    /// Reads the line counts the list left at zero.
    fn read_stats(&mut self, cx: &mut Context<Self>) {
        let refs = self.pulls.stats_wanted();
        let Some(backend) = host::backend(cx).filter(|_| !refs.is_empty()) else {
            return;
        };
        let answer = backend.call::<_, PullRequestListStatsResult>(
            PULL_REQUESTS_LIST_STATS,
            PullRequestListStatsInput { refs: refs.clone() },
        );
        self._stats = Some(cx.spawn(async move |this, cx| {
            // Rows without counts stay as they are when the read fails.
            if let Ok(Ok(result)) = answer.await {
                let _ = this.update(cx, |this, cx| {
                    this.pulls.take_stats(&refs, result);
                    cx.notify();
                });
            }
        }));
    }

    fn select(&mut self, entry: &PullRequestListEntry, cx: &mut Context<Self>) {
        let key = pulls::key(entry);
        if self.selected.as_ref() == Some(&key) {
            self.close_detail(cx);
            return;
        }
        self.selected = Some(key.clone());
        self.detail = Some((key.clone(), Detail::Loading));
        #[cfg(debug_assertions)]
        if host::fake(cx) {
            let detail = tern_listings::testing::pull_request_detail(entry);
            self.detail = Some((key, Detail::Loaded(Box::new(detail))));
            cx.notify();
            return;
        }
        let Some(backend) = host::backend(cx) else {
            self.detail = Some((key, Detail::Failed(t(cx).offline.to_owned())));
            cx.notify();
            return;
        };
        let reference = PullRequestRef {
            project_id: entry.project_id.clone(),
            host: Some(entry.host.clone()),
            repository: entry.repository.clone(),
            number: entry.number,
        };
        let answer = backend.call::<_, PullRequestDetail>(PULL_REQUESTS_DETAIL, reference);
        self._detail = Some(cx.spawn(async move |this, cx| {
            let answer = answer.await;
            let _ = this.update(cx, |this, cx| {
                if this.selected.as_ref() != Some(&key) {
                    return;
                }
                let detail = match answer {
                    Ok(Ok(detail)) => Detail::Loaded(Box::new(detail)),
                    Ok(Err(error)) => {
                        let (line, _) = common::problem_line(&Problem::of(&error), t(cx));
                        Detail::Failed(line)
                    }
                    Err(_) => Detail::Failed(t(cx).offline.to_owned()),
                };
                this.detail = Some((key, detail));
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn close_detail(&mut self, cx: &mut Context<Self>) {
        self.selected = None;
        self.detail = None;
        self._detail = None;
        cx.notify();
    }

    fn render_toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let text = t(cx);
        let page = cx.weak_entity();
        let query = self.query.clone();
        let sort_menu = {
            let page = page.clone();
            common::menu_button(
                "pulls-sort",
                Icon::empty().path("icons/arrow-down-up.svg"),
                text.pull_sort(query.sort),
                move |menu, _, cx| {
                    let text = t(cx);
                    Sort::ALL.iter().fold(menu, |menu, sort| {
                        let (page, sort) = (page.clone(), *sort);
                        menu.item(common::choice(
                            text.pull_sort(sort),
                            query.sort == sort,
                            move |_, cx| {
                                let _ = page
                                    .update(cx, |page, cx| page.set_query(|q| q.sort = sort, cx));
                            },
                        ))
                    })
                },
            )
        };
        let filters_menu = {
            let page = page.clone();
            let query = self.query.clone();
            common::menu_button(
                "pulls-filters",
                Icon::empty().path("icons/settings-2.svg"),
                text.filters,
                move |menu, _, cx| {
                    let text = t(cx);
                    let mut menu = menu.label(text.state);
                    for state in [
                        PullRequestListState::Open,
                        PullRequestListState::Closed,
                        PullRequestListState::Merged,
                        PullRequestListState::All,
                    ] {
                        let page = page.clone();
                        menu = menu.item(common::choice(
                            text.pull_state(state),
                            query.state == state,
                            move |_, cx| {
                                let _ = page
                                    .update(cx, |page, cx| page.set_query(|q| q.state = state, cx));
                            },
                        ));
                    }
                    menu = menu.separator().label(text.involvement);
                    for involvement in [
                        PullRequestInvolvement::All,
                        PullRequestInvolvement::Reviewing,
                        PullRequestInvolvement::Authored,
                    ] {
                        let page = page.clone();
                        menu = menu.item(common::choice(
                            text.pull_involvement(involvement),
                            query.involvement == involvement,
                            move |_, cx| {
                                let _ = page.update(cx, |page, cx| {
                                    page.set_query(|q| q.involvement = involvement, cx)
                                });
                            },
                        ));
                    }
                    menu
                },
            )
        };
        let project_menu = {
            let page = page.clone();
            let current = self.query.project.clone();
            let projects = host::projects(cx);
            let label = current
                .as_ref()
                .and_then(|id| projects.iter().find(|p| &p.id == id))
                .map_or(text.all_projects.to_owned(), |p| p.title.clone());
            common::menu_button(
                "pulls-project",
                Icon::empty().path("icons/folder-git.svg"),
                label,
                move |menu, _, cx| {
                    let text = t(cx);
                    let all = {
                        let page = page.clone();
                        common::choice(text.all_projects, current.is_none(), move |_, cx| {
                            let _ = page
                                .update(cx, |page, cx| page.set_query(|q| q.project = None, cx));
                        })
                    };
                    projects
                        .iter()
                        .fold(menu.item(all).separator(), |menu, project| {
                            let (page, id) = (page.clone(), project.id.clone());
                            let checked = current.as_ref() == Some(&project.id);
                            menu.item(common::choice(
                                project.title.clone(),
                                checked,
                                move |_, cx| {
                                    let id = id.clone();
                                    let _ = page.update(cx, |page, cx| {
                                        page.set_query(|q| q.project = Some(id), cx)
                                    });
                                },
                            ))
                        })
                },
            )
        };
        let labels_menu = {
            let page = page.clone();
            let search = self.query.search.clone();
            let names = self.label_names();
            common::menu_button(
                "pulls-labels",
                Icon::empty().path("icons/tag.svg"),
                text.labels,
                move |menu, _, cx| {
                    if names.is_empty() {
                        return menu
                            .item(PopupMenuItem::new(t(cx).no_labels_listed).disabled(true));
                    }
                    names.iter().fold(menu, |menu, name| {
                        let (page, name, search) = (page.clone(), name.clone(), search.clone());
                        menu.item(common::choice(
                            name.clone(),
                            query::has_label(&search, &name),
                            move |window, cx| {
                                let next = query::toggle_label(&search, &name);
                                let _ =
                                    page.update(cx, |page, cx| page.set_search(next, window, cx));
                            },
                        ))
                    })
                },
            )
        };
        let view_menu = {
            let page = page.clone();
            let mode = self.query.mode;
            let label = if mode == ViewMode::Grouped {
                text.grouped
            } else {
                text.list
            };
            common::menu_button(
                "pulls-view",
                Icon::empty().path("icons/list.svg"),
                label,
                move |menu, _, cx| {
                    let text = t(cx);
                    [
                        (ViewMode::Grouped, text.grouped),
                        (ViewMode::List, text.list),
                    ]
                    .into_iter()
                    .fold(menu.label(text.view), |menu, (value, label)| {
                        let page = page.clone();
                        menu.item(common::choice(label, mode == value, move |_, cx| {
                            let _ =
                                page.update(cx, |page, cx| page.set_query(|q| q.mode = value, cx));
                        }))
                    })
                },
            )
        };
        let refresh = {
            let page = page.clone();
            common::refresh(
                "pulls-refresh",
                text.refresh_pull_requests,
                self.reads.loading() && !self.reads.loading_more(),
                move |_, cx| {
                    let _ = page.update(cx, |page, cx| page.read(false, cx));
                },
            )
        };
        h_flex()
            .w_full()
            .flex_wrap()
            .gap_2()
            .child(
                div().flex_1().min_w(px(240.)).child(
                    Input::new(&self.search)
                        .small()
                        .prefix(
                            Icon::new(IconName::Search)
                                .small()
                                .text_color(cx.theme().muted_foreground),
                        )
                        .cleanable(true),
                ),
            )
            .child(sort_menu)
            .child(filters_menu)
            .child(labels_menu)
            .child(project_menu)
            .child(view_menu)
            .child(refresh)
    }

    /// The labels of the rows read, for the labels menu, by name.
    fn label_names(&self) -> Vec<String> {
        let mut seen = BTreeSet::new();
        let mut names = Vec::new();
        for entry in self.pulls.entries() {
            for label in &entry.labels {
                if seen.insert(label.name.to_lowercase()) {
                    names.push(label.name.clone());
                }
            }
        }
        names.sort_by_key(|name| name.to_lowercase());
        names
    }

    fn render_body(&self, cx: &mut Context<Self>) -> AnyElement {
        let text = t(cx);
        let page = cx.weak_entity();
        let groups = self.pulls.groups(&self.query);
        let shown: usize = groups.iter().map(|(_, rows)| rows.len()).sum();
        if self.pulls.result.is_none() {
            if self.reads.loading() {
                return tern_ui::look::loading_state(text.loading_pull_requests, cx)
                    .py(px(64.))
                    .into_any_element();
            }
            return self.render_problem(cx);
        }
        let failures = read::failures(&self.errors);
        if shown == 0 {
            // A read that failed after an empty one says so, rather than
            // passing the old answer off as the new one.
            if self.problem.is_some() {
                return self.render_problem(cx);
            }
            if failures.is_empty() {
                return self.render_empty(cx);
            }
            return self.render_failed(&failures, cx);
        }
        let mut list = v_flex().w_full().gap_3();
        if !failures.is_empty() {
            list = list.child(common::failures(&failures, cx));
        }
        if let Some(problem) = &self.problem {
            let (line, _) = common::problem_line(problem, text);
            let page = page.clone();
            list = list.child(common::notice(
                "pulls-retry",
                line,
                text,
                move |_, cx| {
                    let _ = page.update(cx, |page, cx| page.read(false, cx));
                },
                cx,
            ));
        }
        for (group, rows) in groups {
            let mut section = v_flex().gap_0p5();
            if let Some(name) = text.group(group) {
                section = section.child(common::group_heading(name, rows.len(), cx));
            }
            for row in rows {
                section = section.child(self.render_row(&row, group, cx));
            }
            list = list.child(section);
        }
        if let Some(result) = &self.pulls.result
            && result.truncated
        {
            let footer = if self.reads.loading_more() {
                h_flex()
                    .gap_2()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(tern_ui::look::Spinner::new().small())
                    .child(text.loading_more)
                    .into_any_element()
            } else {
                let page = page.clone();
                common::small_button("pulls-more", text.load_more_pull_requests, move |_, cx| {
                    let _ = page.update(cx, |page, cx| page.read(true, cx));
                })
            };
            list = list.child(h_flex().w_full().justify_center().py_3().child(footer));
        }
        list.into_any_element()
    }

    fn render_problem(&self, cx: &mut Context<Self>) -> AnyElement {
        let text = t(cx);
        let page = cx.weak_entity();
        let problem = self.problem.clone().unwrap_or(Problem::Offline);
        let (title, hint) = match &problem {
            Problem::Unsupported => (
                text.unsupported.to_owned(),
                text.unsupported_hint.to_owned(),
            ),
            Problem::Offline => (
                text.pull_requests_unread.to_owned(),
                text.offline.to_owned(),
            ),
            Problem::Failed(detail) => (text.pull_requests_unread.to_owned(), detail.clone()),
        };
        common::empty(
            Icon::empty().path("icons/git-pull-request.svg"),
            title,
            hint,
            vec![common::small_button(
                "pulls-again",
                text.check_again,
                move |_, cx| {
                    let _ = page.update(cx, |page, cx| page.read(false, cx));
                },
            )],
            cx,
        )
    }

    /// Nothing to show because projects could not be read: what each one
    /// needs, rather than saying there are no pull requests.
    fn render_failed(&self, failures: &[read::Failure], cx: &mut Context<Self>) -> AnyElement {
        let text = t(cx);
        let page = cx.weak_entity();
        v_flex()
            .w_full()
            .gap_3()
            .child(common::failures(failures, cx))
            .child(common::empty(
                Icon::empty().path("icons/git-pull-request.svg"),
                text.pull_requests_unread,
                text.unread_projects_hint,
                vec![common::small_button(
                    "pulls-again",
                    text.check_again,
                    move |_, cx| {
                        let _ = page.update(cx, |page, cx| page.read(false, cx));
                    },
                )],
                cx,
            ))
            .into_any_element()
    }

    /// Upstream's `PullRequestListEmptyState`: no projects, nothing matching
    /// the search, nothing under the filters, or none at all.
    fn render_empty(&self, cx: &mut Context<Self>) -> AnyElement {
        let text = t(cx);
        let page = cx.weak_entity();
        let icon = Icon::empty().path("icons/git-pull-request.svg");
        let again = {
            let page = page.clone();
            common::small_button("pulls-again", text.check_again, move |_, cx| {
                let _ = page.update(cx, |page, cx| page.read(false, cx));
            })
        };
        if !host::fake(cx) && host::projects(cx).is_empty() {
            return common::empty(
                icon,
                text.no_projects,
                text.no_projects_pull_requests_hint,
                vec![],
                cx,
            );
        }
        let typed = query::pull_search(&self.query.search).text;
        if !typed.is_empty() {
            let shown: String = typed.chars().take(48).collect();
            let clear =
                common::small_button("pulls-clear", text.clear_search, move |window, cx| {
                    let _ = page.update(cx, |page, cx| page.set_search(String::new(), window, cx));
                });
            return common::empty(
                icon,
                (text.nothing_matches)(&shown),
                text.pull_requests_search_hint,
                vec![clear, again],
                cx,
            );
        }
        let more = self
            .pulls
            .result
            .as_ref()
            .is_some_and(|result| result.truncated)
            .then(|| {
                let page = cx.weak_entity();
                common::small_button("pulls-more", text.load_more_pull_requests, move |_, cx| {
                    let _ = page.update(cx, |page, cx| page.read(true, cx));
                })
            });
        let buttons = more.into_iter().chain([again]).collect();
        if self.query.filtered() {
            common::empty(
                icon,
                text.nothing_under_filters,
                text.pull_requests_widen_hint,
                buttons,
                cx,
            )
        } else {
            common::empty(
                icon,
                text.no_pull_requests,
                text.no_pull_requests_hint,
                buttons,
                cx,
            )
        }
    }

    /// A row as upstream's `PullRequestRow`: the state glyph, then the
    /// number, the title and the checks, over the project, author, labels,
    /// branches, size and age.
    fn render_row(
        &self,
        entry: &PullRequestListEntry,
        group: Group,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let text = t(cx);
        let theme = cx.theme();
        let key = pulls::key(entry);
        let selected = self.selected.as_ref() == Some(&key);
        let id = SharedString::from(format!(
            "pull-{group:?}-{}-{}-{}",
            entry.host, entry.repository, entry.number
        ));
        let page = cx.weak_entity();
        let clicked = entry.clone();
        let size = (entry.additions + entry.deletions > 0).then(|| {
            h_flex()
                .flex_none()
                .gap_1()
                .font_family(theme.mono_font_family.clone())
                .child(
                    div()
                        .text_color(theme.success)
                        .child(format!("+{}", entry.additions)),
                )
                .child(
                    div()
                        .text_color(theme.danger)
                        .child(format!("−{}", entry.deletions)),
                )
        });
        common::row(id, selected, cx)
            .child(div().pt(px(3.)).child(glyph::pull_state(
                entry.state,
                entry.is_draft,
                entry.mergeability,
                cx,
            )))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_0p5()
                    .child(
                        h_flex()
                            .min_w_0()
                            .gap_1p5()
                            .child(common::number(format!("#{}", entry.number), cx))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_sm()
                                    .child(entry.title.clone()),
                            )
                            .children(
                                entry
                                    .review_decision
                                    .and_then(|review| glyph::review(review, text, cx)),
                            )
                            .children(entry.checks_state.map(|checks| glyph::checks(checks, cx))),
                    )
                    .child(
                        h_flex()
                            .min_w_0()
                            .gap_1p5()
                            .text_size(px(11.))
                            .text_color(theme.muted_foreground)
                            .child(div().flex_none().child(entry.project_title.clone()))
                            .children(
                                entry
                                    .author
                                    .as_ref()
                                    .map(|author| div().flex_none().child(author.login.clone())),
                            )
                            .child(common::labels(&entry.labels, common::ROW_LABELS, cx))
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .font_family(theme.mono_font_family.clone())
                                    .child(format!(
                                        "{} → {}",
                                        entry.head_branch, entry.base_branch
                                    )),
                            )
                            .children(size)
                            .child(div().flex_1())
                            .children(
                                common::ago(&entry.updated_at, text)
                                    .map(|ago| div().flex_none().child(ago)),
                            ),
                    ),
            )
            .on_click(move |_, _, cx| {
                let _ = page.update(cx, |page, cx| page.select(&clicked, cx));
            })
            .into_any_element()
    }

    fn render_detail(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (key, detail) = self.detail.as_ref()?;
        let entry = self
            .pulls
            .entries()
            .iter()
            .find(|entry| &pulls::key(entry) == key)
            .map(|entry| self.pulls.with_stats(entry))?;
        let page = cx.weak_entity();
        Some(pull_detail::render(
            &entry,
            detail,
            move |_, cx| {
                let _ = page.update(cx, |page, cx| page.close_detail(cx));
            },
            cx,
        ))
    }
}

impl Focusable for PullRequestsPage {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for PullRequestsPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let text: &'static Text = t(cx);
        let theme = cx.theme();
        v_flex()
            .key_context(crate::CONTEXT)
            .track_focus(&self.focus)
            .on_action(|_: &crate::ClosePage, window, cx| host::back(window, cx))
            .size_full()
            .min_w_0()
            .bg(theme.background)
            .child(common::header("pulls-back", text.pull_requests, text, cx))
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(
                        div()
                            .id("pulls-list")
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .overflow_y_scroll()
                            .child(
                                v_flex()
                                    .w_full()
                                    .max_w(px(LIST_WIDTH))
                                    .mx_auto()
                                    .px_6()
                                    .py_4()
                                    .gap_4()
                                    .child(self.render_toolbar(cx))
                                    .child(self.render_body(cx)),
                            ),
                    )
                    .children(self.render_detail(cx)),
            )
    }
}
