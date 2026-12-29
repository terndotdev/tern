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
use tern_listings::agent::{self, AgentState};
use tern_listings::links;
use tern_listings::opening;
use tern_listings::pulls::{self, Group, Pulls, PullsQuery, Sort};
use tern_listings::query;
use tern_listings::read::{self, Body, Problem, Reads, ViewMode};
use tern_protocol::ids::ProjectId;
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

#[cfg(test)]
mod tests;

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
    /// The project the setting opened the page on, until the first answer
    /// lands (`tern_listings::opening::widens`).
    opened_on: Option<ProjectId>,
    detail_read: u64,
    _detail: Option<Task<()>>,
    _settle: Option<Task<()>>,
    _search: Subscription,
}

impl PullRequestsPage {
    /// The page on `project`'s rows, or every project's for `None`, as
    /// `tern_listings::opening::project` picks it.
    pub fn new(project: Option<ProjectId>, window: &mut Window, cx: &mut Context<Self>) -> Self {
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
            query: PullsQuery {
                project: project.clone(),
                ..PullsQuery::default()
            },
            pulls: Pulls::default(),
            reads: Reads::default(),
            problem: None,
            errors: Vec::new(),
            selected: None,
            detail: None,
            _read: None,
            _stats: None,
            opened_on: project,
            detail_read: 0,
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

    /// Focuses the list search and selects its query.
    pub fn focus_search(&self, window: &mut Window, cx: &mut App) {
        self.search.update(cx, |search, cx| {
            search.focus(window, cx);
            search.select_all(window, cx);
        });
    }

    /// Reads again from the first page, as the page does when it opens.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        self.read_soon(cx);
    }

    /// Reads on the app's next turn rather than now: the app opens and
    /// refreshes a page while it updates the workspace, which the host reads
    /// for the server, and reading an entity while it updates panics.
    fn read_soon(&mut self, cx: &mut Context<Self>) {
        self._settle = None;
        let page = cx.weak_entity();
        cx.defer(move |cx| {
            let _ = page.update(cx, |page, cx| page.read(false, cx));
        });
    }

    fn search_changed(&mut self, cx: &mut Context<Self>) {
        let typed = self.search.read(cx).value().to_string();
        if !self.change_query(|query| query.search = typed, cx) {
            return;
        }
        self._settle = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SETTLE).await;
            let _ = this.update(cx, |this, cx| this.read(false, cx));
        }));
    }

    fn set_query(&mut self, change: impl FnOnce(&mut PullsQuery), cx: &mut Context<Self>) {
        if self.change_query(change, cx) {
            self.read(false, cx);
        }
    }

    /// A different server query starts without the previous query's rows,
    /// pagination or selection, even during the typing delay.
    fn change_query(
        &mut self,
        change: impl FnOnce(&mut PullsQuery),
        cx: &mut Context<Self>,
    ) -> bool {
        let before = self.query.input(None);
        change(&mut self.query);
        let changed = before != self.query.input(None);
        if changed {
            self.reads.start(false);
            self._read = None;
            self._settle = None;
            self.pulls = Default::default();
            self.problem = None;
            self.errors.clear();
            self._stats = None;
            self.close_detail(cx);
        } else {
            cx.notify();
        }
        changed
    }

    fn set_search(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        self.search
            .update(cx, |input, cx| input.set_value(text, window, cx));
        // Programmatic changes to the input do not emit InputEvent::Change.
        self.search_changed(cx);
    }

    /// On the first answer to a page the setting opened on a project: when
    /// no host reads that project (`hosts_projects` is zero), shows every
    /// project instead and reads again. Whether it did.
    fn widen(&mut self, hosts_projects: u64, cx: &mut Context<Self>) -> bool {
        let opened_on = self.opened_on.take();
        if !opening::widens(
            opened_on.as_ref(),
            self.query.project.as_ref(),
            hosts_projects,
        ) {
            return false;
        }
        self.set_query(|query| query.project = None, cx);
        true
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
            if !more && self.widen(fake.providers.iter().map(|h| h.project_count).sum(), cx) {
                return;
            }
            self.pulls.take(fake, more);
            self.retain_detail(cx);
            let asked = self.pulls.stats_wanted();
            self.pulls.take_stats(
                &asked,
                tern_listings::testing::stats(&[(640, 412, 87), (633, 1210, 340), (41, 12, 3)]),
            );
            cx.notify();
            return;
        }
        let Some(backend) = host::backend(cx) else {
            self._read = None;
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
                        if !more
                            && this
                                .widen(result.providers.iter().map(|h| h.project_count).sum(), cx)
                        {
                            return;
                        }
                        this.problem = None;
                        let errors = std::mem::take(&mut result.errors);
                        if !more {
                            this.errors.clear();
                        }
                        this.errors.extend(errors);
                        this.pulls.take(result, more);
                        this.retain_detail(cx);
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
        self.detail_read += 1;
        let id = self.detail_read;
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
                if id != this.detail_read || this.selected.as_ref() != Some(&key) {
                    return;
                }
                let detail = match answer {
                    Ok(Ok(detail)) => Detail::Loaded(Box::new(detail)),
                    Ok(Err(error)) => {
                        let line = common::problem_line(&Problem::of(&error), t(cx));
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

    fn retain_detail(&mut self, cx: &mut Context<Self>) {
        if let Some(selected) = &self.selected
            && !self
                .pulls
                .entries()
                .iter()
                .any(|entry| &pulls::key(entry) == selected)
        {
            self.close_detail(cx);
        }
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
                self.reads.loading_first_page()
                    && (self.pulls.result.is_some() || self.problem.is_some()),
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
        let failures = read::failures(&self.errors);
        let body = self.reads.body(
            self.pulls.result.is_some(),
            shown,
            self.problem.is_some(),
            !failures.is_empty(),
        );
        match body {
            Body::Loading => {
                return common::list_skeleton(self.query.mode, text.loading_pull_requests, cx)
                    .into_any_element();
            }
            Body::Problem => return self.render_problem(cx),
            Body::Failed => return self.render_failed(&failures, cx),
            Body::Empty => return self.render_empty(cx),
            Body::Rows => {}
        }
        let mut list = v_flex().w_full().gap_3();
        if !failures.is_empty() {
            list = list.child(common::failures(&failures, cx));
        }
        if let Some(problem) = &self.problem {
            list = list.child(common::notice(
                common::problem_line(problem, text),
                text,
                cx,
            ));
        }
        let threads = host::threads(cx);
        let steps = host::step_threads(cx);
        for (group, rows) in groups {
            let mut section = v_flex().gap_0p5();
            if let Some(name) = text.group(group) {
                section = section.child(common::group_heading(name, rows.len(), cx));
            }
            for row in rows {
                let linked = links::pull_request_threads(&row, &threads);
                let agent = agent::pressing(linked, &steps);
                section = section.child(self.render_row(&row, group, agent, cx));
            }
            list = list.child(section);
        }
        if let Some(result) = &self.pulls.result
            && result.truncated
        {
            let page = page.clone();
            let footer = common::load_more(
                "pulls-more",
                self.reads.loading_more(),
                text,
                move |_, cx| {
                    let _ = page.update(cx, |page, cx| page.read(true, cx));
                },
                cx,
            );
            list = list.child(h_flex().w_full().justify_center().py_3().child(footer));
        }
        list.into_any_element()
    }

    fn render_problem(&self, cx: &App) -> AnyElement {
        let text = t(cx);
        common::list_problem(
            Icon::empty().path("icons/git-pull-request.svg"),
            text.pull_requests_unread,
            self.problem.as_ref(),
            text,
            cx,
        )
    }

    /// Nothing to show because projects could not be read: what each one
    /// needs, rather than saying there are no pull requests.
    fn render_failed(&self, failures: &[read::Failure], cx: &App) -> AnyElement {
        let text = t(cx);
        v_flex()
            .w_full()
            .gap_3()
            .child(common::failures(failures, cx))
            .child(common::empty(
                Icon::empty().path("icons/git-pull-request.svg"),
                text.pull_requests_unread,
                text.unread_projects_hint,
                None,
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
        if !host::fake(cx) && host::projects(cx).is_empty() {
            return common::empty(
                icon,
                text.no_projects,
                text.no_projects_pull_requests_hint,
                None,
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
                Some(clear),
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
                common::load_more(
                    "pulls-more",
                    self.reads.loading_more(),
                    text,
                    move |_, cx| {
                        let _ = page.update(cx, |page, cx| page.read(true, cx));
                    },
                    cx,
                )
            });
        if self.query.filtered() {
            common::empty(
                icon,
                text.nothing_under_filters,
                text.pull_requests_widen_hint,
                more,
                cx,
            )
        } else {
            common::empty(
                icon,
                text.no_pull_requests,
                text.no_pull_requests_hint,
                more,
                cx,
            )
        }
    }

    /// A row as upstream's `PullRequestRow`: the state glyph, then the
    /// number, the title, the agent state of a linked thread and the checks,
    /// over the project, author, labels, branches, size and age.
    fn render_row(
        &self,
        entry: &PullRequestListEntry,
        group: Group,
        agent: Option<AgentState>,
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
                            .children(agent.map(|state| glyph::agent(state, text, cx)))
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
                            .min_h(px(common::META_HEIGHT))
                            // What does not fit goes on a line of its own, as
                            // GitHub's labels do, rather than being cut.
                            .flex_wrap()
                            .gap_x_1p5()
                            .gap_y_1()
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
            .child(common::header(text.pull_requests, cx))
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
