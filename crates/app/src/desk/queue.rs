//! How the state is changed and what follows from it: an input goes in, what it
//! leads to is carried out, and as the update ends, the views and the clock hear
//! of what is new (docs/state.md).

use std::time::{Duration, Instant};

use gpui_kit::component::notification::Notification;
use tern_core::{Job, RpcError};
use tern_git::branches::Refs;
use tern_protocol::shell::{ArchivedShellSnapshot, GET_ARCHIVED_SHELL};
use tern_protocol::vcs::{StatusInput, VCS_REFRESH_STATUS};
use tern_scheduled::workflows;
use tern_thread_panel::sections::Section;
use tern_ui::Sends;
use tokio::sync::oneshot;

use super::*;
use crate::state::{
    Carried, Compose, Counts, DraftChange, Effect, GitChange, GitEffect, GitRequest, Layer,
    LayerId, Open, Out, Reply, Request, Shown, WorkflowsChange,
};

#[cfg(test)]
mod tests;

/// What is left of [`Out`] once what it asks is asked.
pub(super) struct After {
    pub(super) effects: Vec<Effect>,
    pub(super) refused: Option<Origin>,
    pub(super) changed: bool,
    pub(super) moved: Vec<ProjectMoved>,
    pub(super) reply: Option<Reply>,
}

impl After {
    pub(super) fn nothing() -> Self {
        Self {
            effects: Vec::new(),
            refused: None,
            changed: false,
            moved: Vec::new(),
            reply: None,
        }
    }
}

impl Desk {
    /// Takes `input` in and carries out what it leads to. The window draws again
    /// after each, as it reads what it draws itself from the state.
    pub(super) fn take(&mut self, input: Input, cx: &mut Context<Self>) {
        let After {
            effects,
            refused,
            // For what the window does of an event itself.
            changed: _,
            moved: _,
            // Who needs it takes it by `take_for_reply`.
            reply: _,
        } = self.apply(input, cx);
        // Only a server refuses, and what it says comes in by `take_in`.
        debug_assert!(refused.is_none());
        for effect in effects {
            self.carry_out(effect, cx);
        }
        cx.notify();
    }

    /// The same for what the window has something of, such as the text of a file: gives what
    /// the state says to do with that.
    pub(super) fn take_for_reply(&mut self, input: Input, cx: &mut Context<Self>) -> Option<Reply> {
        let After { effects, reply, .. } = self.apply(input, cx);
        for effect in effects {
            self.carry_out(effect, cx);
        }
        cx.notify();
        reply
    }

    /// Takes in what changes nothing on screen, so nothing is drawn again for it.
    pub(super) fn take_quietly(&mut self, input: Input, cx: &mut Context<Self>) {
        let After {
            effects,
            refused,
            changed,
            moved,
            reply,
        } = self.apply(input, cx);
        debug_assert!(effects.is_empty() && refused.is_none() && reply.is_none());
        debug_assert!(!changed && moved.is_empty());
    }

    /// Takes in what comes again and again, such as a look at who Claude is signed in as,
    /// and mostly changes nothing. The window draws only what is another then, where
    /// [`Self::take`] would draw all of it each time.
    pub(super) fn take_again(&mut self, input: Input, cx: &mut Context<Self>) {
        let footer = |state: &State| (state.notice().cloned(), state.failure().cloned());
        let before = footer(&self.state);
        let After {
            effects,
            refused,
            changed,
            moved,
            reply,
        } = self.apply(input, cx);
        debug_assert!(refused.is_none() && reply.is_none());
        debug_assert!(!changed && moved.is_empty());
        for effect in effects {
            self.carry_out(effect, cx);
        }
        self.show(cx);
        // The window draws the footer itself.
        if footer(&self.state) != before {
            cx.notify();
        }
    }

    /// Takes in what a conversation says of itself, before the next event. The conversation
    /// draws itself again, and the rest of the window only what is another then.
    pub(super) fn hear(&mut self, told: ToHear, cx: &mut Context<Self>) {
        let ToHear(Some(told)) = told else {
            return;
        };
        let After {
            effects,
            refused,
            changed,
            moved,
            reply,
        } = self.apply(Input::Talk(told), cx);
        debug_assert!(refused.is_none() && reply.is_none());
        debug_assert!(!changed && moved.is_empty());
        for effect in effects {
            self.carry_out(effect, cx);
        }
    }

    /// Has both conversations read their rows once after the items that came together.
    pub(super) fn flush_rows(&mut self, cx: &mut Context<Self>) {
        for view in self.stage.conversations.views() {
            let told = view.update(cx, |view, cx| view.flush_rows(cx));
            self.hear(told, cx);
        }
    }

    /// Changes the state by `input`, keeps the connections and the views there have
    /// to be and asks what it calls for.
    pub(super) fn apply(&mut self, input: Input, cx: &mut Context<Self>) -> After {
        let Out {
            requests,
            effects,
            refused,
            changed,
            moved,
            reply,
        } = self.state.apply(input, cx.background_executor().now());
        let Open {
            connected,
            finishing,
            terminals,
            setup_terminals,
            watches,
            awake,
            panels,
            devices,
            screen_window,
            mac_app,
            docker,
            layers,
            workflows,
            talks,
        } = self.state.open();
        self.runs.keep(&connected, &finishing, &watches, awake);
        self.stage.panels.keep(&panels);
        self.stage.pages.keep(&layers, workflows);
        self.keep_devices(devices, cx);
        self.keep_mac_app(mac_app, cx);
        self.keep_device_lists(&panels, cx);
        self.keep_screen_window(screen_window.as_ref(), cx);
        self.keep_docker(docker, cx);
        self.keep_terminal_views(terminals, cx);
        self.keep_setup_terminals(setup_terminals, cx);
        for (pane, talk) in [Pane::Main, Pane::Beside].into_iter().zip(talks) {
            let view = self.stage.conversations.of(pane);
            view.update(cx, |view, cx| view.follow_stream(&talk, cx));
            self.turn_composer(pane, talk, cx);
        }
        for request in requests {
            self.ask(request, cx);
        }
        self.end_drag_of_gone(cx);
        After {
            effects,
            refused,
            changed,
            moved,
            reply,
        }
    }

    /// Lets a view send what the user asks by it: `wrap` says for whom as they do, and
    /// `take` gets it once the update that sends is over.
    pub(super) fn sending<T: 'static, I: 'static>(
        &self,
        wrap: impl Fn(T) -> I + Send + Sync + 'static,
        take: fn(&mut Self, I, &mut Window, &mut Context<Self>),
        cx: &Context<Self>,
    ) -> Sends<T> {
        self.door.sending(wrap, take, cx)
    }

    /// The same for a click on something that is not in the state yet. Like one that is,
    /// it does nothing once the window is elsewhere than it was drawn for.
    pub(super) fn on_click<T: 'static>(
        &self,
        run: fn(&mut Self, T, &mut Window, &mut Context<Self>),
        cx: &Context<Self>,
    ) -> Sends<T> {
        let place = self.state.place();
        self.sending(
            move |asked| (place, run, asked),
            |this, (place, run, asked), window, cx| {
                if place == this.state.place() {
                    run(this, asked, window, cx);
                }
            },
            cx,
        )
    }

    /// Shows `note` over the window, once this update of it is over.
    pub(super) fn push_note(&self, note: Notification, cx: &mut Context<Self>) {
        let push = |_: &mut Self, note, window: &mut Window, cx: &mut Context<Self>| {
            window.push_notification(note, cx);
        };
        self.sending(|note| note, push, cx).send(note, cx);
    }

    /// The same for a click on the page `id`, which does nothing once that closed.
    pub(super) fn of_layer<T: 'static>(
        &self,
        layer: Layer,
        id: LayerId,
        run: fn(&mut Self, T, &mut Window, &mut Context<Self>),
        cx: &Context<Self>,
    ) -> Sends<T> {
        self.sending(
            move |asked| (layer, id, run, asked),
            |this, (layer, id, run, asked), window, cx| {
                if this.state.layer_id(layer) == Some(id) {
                    run(this, asked, window, cx);
                }
            },
            cx,
        )
    }

    fn ask(&mut self, request: Request, cx: &mut Context<Self>) {
        match request {
            Request::Dispatch { server, command } => {
                if let Some(backend) = self.runs.backend(server) {
                    backend.dispatch(*command);
                }
            }
            Request::ChangeProject { server, change } => {
                if let Some(backend) = self.runs.backend(server) {
                    backend.mutate_project(*change);
                }
            }
            Request::MakeNoProject { server, ticket } => {
                let Some(backend) = self.runs.backend(server) else {
                    return;
                };
                let made = no_project::ask(backend);
                let job = ticket.read(async move { Ok(made.await) }, Input::NoProjectMade);
                self.run_job(job, cx);
            }
            Request::CheckProvider {
                server,
                instance,
                input,
                ticket,
            } => {
                let Some(backend) = self.runs.backend(server) else {
                    return;
                };
                let answer = backend.refresh_provider(input);
                // A connection that ends first drops the answer: the check is over
                // all the same.
                let answer = async move { answer.await.unwrap_or(Ok(())) };
                let job = ticket.read(answer, move |answer| Input::ProviderChecked {
                    server,
                    instance,
                    answer,
                });
                self.run_job(job, cx);
            }
            Request::CheckProviders { server, instance } => {
                if let Some(backend) = self.runs.backend(server) {
                    backend.refresh_providers(instance);
                }
            }
            Request::FollowSetup { server, instances } => {
                if let Some(backend) = self.runs.backend(server) {
                    backend.watch_provider_setup(instances);
                }
            }
            Request::FollowConversation { server, thread } => {
                if let Some(backend) = self.runs.backend(server) {
                    backend.open_thread(thread);
                }
            }
            Request::FollowBeside { server, thread } => {
                if let Some(backend) = self.runs.backend(server) {
                    backend.open_side_thread(thread);
                }
            }
            Request::Watch { server, id, watch } => self.watch(server, id, watch, cx),
            Request::Limits { server, request } => self.ask_limits(server, request, cx),
            Request::Accounts(request) => self.ask_of_accounts(request, cx),
            Request::ClaudeSetup { server, request } => {
                self.ask_claude_setup(server, request, cx);
            }
            Request::CloseTerminal {
                server,
                thread,
                terminal,
            } => {
                if let Some(backend) = self.runs.backend(server) {
                    tern_terminal::server::close(backend, thread, terminal);
                }
            }
            Request::SearchMessages { server, query } => {
                if let Some(backend) = self.runs.backend(server) {
                    backend.search_threads(query);
                }
            }
            Request::LoadAttachment { server, attachment } => {
                if let Some(backend) = self.runs.backend(server) {
                    backend.load_attachment(attachment);
                }
            }
            Request::Git { server, request } => match request {
                GitRequest::ReadStatus {
                    request,
                    folder,
                    branch_alone,
                } => {
                    if let Some(backend) = self.runs.backend(server) {
                        backend.git_status(request, folder, branch_alone);
                    }
                }
                GitRequest::CheckBranch { folder, ticket } => {
                    let Some(backend) = self.runs.backend(server) else {
                        return;
                    };
                    let answer = backend.call(
                        VCS_REFRESH_STATUS,
                        StatusInput {
                            cwd: folder,
                            local_only: true,
                        },
                    );
                    let answer = async move {
                        let answered = answer.await.unwrap_or(Err(RpcError::Interrupted));
                        answered.map_err(|error| error.to_string())
                    };
                    let job = ticket.read(answer, |answer| {
                        Input::Git(GitChange::BranchChecked(answer))
                    });
                    self.run_job(job, cx);
                }
                GitRequest::Run(input) => {
                    if let Some(backend) = self.runs.backend(server) {
                        backend.run_git_action(*input);
                    }
                }
                GitRequest::ReadRefs { folder, ticket } => {
                    let backend = self.runs.backend(server);
                    let answer = backend.map(|backend| backend.find_refs(folder));
                    let answer = async move {
                        let answered = match answer {
                            Some(answer) => answer.await.ok(),
                            None => None,
                        };
                        let interrupted = || Err(RpcError::Interrupted.to_string());
                        answered.unwrap_or_else(interrupted).map(Refs::from)
                    };
                    let job = ticket.read(answer, |answer| {
                        Input::Git(GitChange::Draft(DraftChange::RefsRead(answer)))
                    });
                    self.run_job(job, cx);
                }
                GitRequest::CheckOut { folder, branch } => {
                    if let Some(backend) = self.runs.backend(server) {
                        backend.switch_ref(folder, branch);
                    }
                }
                GitRequest::CreateBranch { folder, branch } => {
                    if let Some(backend) = self.runs.backend(server) {
                        backend.create_ref(folder, branch);
                    }
                }
            },
            Request::ReadFile {
                server,
                cwd,
                path,
                line,
            } => {
                if let Some(backend) = self.runs.backend(server) {
                    backend.read_file(cwd, path, line);
                }
            }
            Request::SearchFiles {
                server,
                number,
                input,
            } => {
                if let Some(backend) = self.runs.backend(server) {
                    backend.search_contents(number, input);
                }
            }
            Request::StopSearch { server } => {
                if let Some(backend) = self.runs.backend(server) {
                    backend.cancel_content_search();
                }
            }
            Request::ReadArchive { server, ticket } => {
                let backend = self.runs.backend(server);
                let answer = backend.map(|backend| {
                    backend
                        .call::<_, ArchivedShellSnapshot>(GET_ARCHIVED_SHELL, serde_json::json!({}))
                });
                let answer = async move {
                    let answered = match answer {
                        Some(answer) => answer.await.ok(),
                        None => None,
                    };
                    let answered = answered.unwrap_or(Err(RpcError::Interrupted));
                    answered.map_err(|error| error.to_string())
                };
                self.run_job(ticket.read(answer, Input::ArchiveRead), cx);
            }
            Request::Workflows { server, request } => {
                let backend = self.runs.backend(server);
                let answer = backend.and_then(|backend| workflows::server::ask(backend, request));
                if let Some(answer) = answer {
                    let answered = async move {
                        let answer = answer.await;
                        let answered = WorkflowsChange::Answered { server, answer };
                        Some(Input::Workflows(answered))
                    };
                    self.run_job(Job(Box::pin(answered)), cx);
                }
            }
            Request::Send { server, send } => self.send_out(server, send),
            Request::Answer {
                server,
                command,
                attached,
            } => {
                if let Some(backend) = self.runs.backend(server) {
                    backend.answer(*command, attached);
                }
            }
            Request::WriteFile(request) => self.write_file(request, cx),
            Request::CloseDevice { server, input } => {
                if let Some(backend) = self.runs.backend(server) {
                    // Sent at once. The next state of the devices says how it went.
                    drop(tern_devices::server::call(
                        backend,
                        tern_devices::server::DeviceCall::Close(input),
                    ));
                }
            }
            Request::TellBrowsers { server, report } => {
                if let Some(backend) = self.runs.backend(server) {
                    let told = tern_preview::automation::report(backend, report);
                    cx.background_spawn(told).detach();
                }
            }
            Request::Stash(request) => self.ask_git_cli(request, cx),
        }
    }

    /// Runs `job` and takes its answer in, if it has one.
    pub(super) fn run_job(&self, job: Job<Input>, cx: &mut Context<Self>) {
        let door = self.door.clone();
        cx.spawn(async move |this, cx| {
            let Some(input) = job.0.await else {
                return;
            };
            door.enter(&this, cx, |this, cx| this.take(input, cx)).await;
        })
        .detach();
    }

    pub(super) fn carry_out(&mut self, effect: Effect, cx: &mut Context<Self>) {
        match effect {
            Effect::Tell(tell) => self.tell(&tell, cx),
            Effect::NoProjectRefused(refusal) => self.say_no_project_refused(refusal, cx),
            Effect::ServerGone => self.say_server_gone(cx),
            Effect::TitleKept => self.say(sidebar_text(cx).title_kept, cx),
            Effect::TitleFailed(reason) => {
                self.fail((sidebar_text(cx).title_failed)(reason.as_deref()), cx);
            }
            Effect::Moved => self.open_conversation(cx),
            Effect::ServerCame => self.server_came(cx),
            Effect::DeviceListShown => self.device_list_shown(cx),
            Effect::PanelCame(came) => self.panel_came(came, cx),
            Effect::PanelTaken { project, thread } => self.panel_taken(project, thread, cx),
            Effect::BesideMoved => self.show_beside(cx),
            Effect::SideChatEnded { fork, end, by_user } => {
                self.side_chat_ended(fork, end, by_user, cx);
            }
            Effect::AskForSdk { server, instance } => {
                self.ask_for_claude_sdk(server, instance, cx);
            }
            Effect::LookFor(pane, sought) => {
                let view = self.stage.conversations.of(pane).read(cx);
                let sought = sought.into_iter();
                let looked = sought.map(|sought| (view.has(&sought, cx), sought));
                let looked = looked.map(|(has, sought)| (sought, has)).collect();
                self.take(Input::Talk(TalkChange::LookedFor(looked)), cx);
            }
            Effect::TreesMoved => self.show_trees(cx),
            Effect::DrawerClosed => Self::remember_drawer_closed(cx),
            Effect::Refocus(keys) => self.stage.terminals.refocus = Some(keys),
            Effect::Accounts(effect) => self.account_effect(effect, cx),
            Effect::HeldBack(held) => self.held_back(held, cx),
            Effect::WorkflowActFailed { server, command } => {
                self.say_workflow_failure(server, command, cx);
            }
            Effect::FormAnswered { form, answer } => self.stage.pages.answer_form(form, *answer),
            Effect::Save(effect) => self.follow_save(effect),
            Effect::Leave(effect) => self.follow_leaving(effect, cx),
            Effect::Compose(Compose { pane, text, files }) => {
                let pictures = &self.stage.conversations.pictures;
                let files = files.map(|files| pictures.take_back(files));
                let composer = self.composer(pane, cx);
                composer.update(cx, |composer, cx| composer.compose(text, files, cx));
            }
            Effect::DraftBack(pane) => {
                let composer = self.composer(pane, cx);
                composer.update(cx, |composer, cx| composer.draft_came(cx));
            }
            Effect::EditOvertaken(pane) => {
                let text = self.composer(pane, cx).read(cx).text(cx);
                self.take(Input::Talk(TalkChange::EditOvertaken { pane, text }), cx);
            }
            Effect::AnswerOn(pane) => self.go_on_from(pane, cx),
            Effect::AnswerCarried(pane, question, was) => {
                let text = self.composer(pane, cx).read(cx).text(cx);
                // One that was sent left its composer empty, which takes nothing of it away.
                if was == Carried::Typed || !text.is_empty() {
                    let stream = self.state.talk(pane).stream;
                    let ask = TalkAsk::Answer(AnswerAsk::Holds { question, text });
                    self.take(Input::Talk(TalkChange::Asked { stream, ask }), cx);
                }
                if was == Carried::Sent {
                    let composer = self.composer(pane, cx);
                    composer.update(cx, |composer, cx| composer.answer_refused(cx));
                }
            }
            Effect::AnswerRefused(pane) => {
                let composer = self.composer(pane, cx);
                composer.update(cx, |composer, cx| composer.answer_refused(cx));
            }
            Effect::Git(effect) => match effect {
                GitEffect::BranchMoved => self.branch_moved(cx),
                GitEffect::Confirm(confirm) => self.confirm_git_action(*confirm, cx),
                GitEffect::Explain(reason) => self.say_git_reason(reason, cx),
                GitEffect::CheckoutChanged => {
                    self.fail(tern_git_view::text::t(cx).git_checkout_changed, cx);
                }
                GitEffect::Failed(failed) => self.git_action_failed(failed, cx),
                GitEffect::LeaveStash(slot) => self.leave_stash(slot, cx),
                GitEffect::StashesListed => self.leave_gone_stash(cx),
                GitEffect::StashChanges { oid, changes } => {
                    self.stash_changes_read(&oid, &changes, cx);
                }
                GitEffect::StashEnded(ended) => self.stash_ended(*ended, cx),
                GitEffect::CheckoutFailed(reason) => {
                    let t = tern_git_view::text::t(cx);
                    self.fail((t.could_not_switch_branch)(&reason), cx);
                }
            },
        }
    }

    /// Has the user go on from the question whose choice showed for long enough, once this
    /// update is over: what the composer holds takes the window to read.
    fn go_on_from(&mut self, pane: Pane, cx: &mut Context<Self>) {
        let advance = self.sending(
            |pane| pane,
            |this, pane, window, cx| {
                let composer = this.composer(pane, cx);
                composer.update(cx, |composer, cx| composer.advance_question(window, cx));
            },
            cx,
        );
        advance.send(pane, cx);
    }

    /// Hands on what is new once the inputs are in, and waits for the next time
    /// the state names. It draws nothing when nothing is.
    ///
    /// It runs where an update of the window ends: whenever the window is to be
    /// drawn again, which each input leads to, and after a batch of events, which
    /// may have changed a conversation alone. So no change has to remember it.
    pub(super) fn show(&mut self, cx: &mut Context<Self>) {
        debug_assert!(
            self.askers_match(),
            "whoever asked for a side chat hears once"
        );
        debug_assert!(
            (self.stage.pages).match_layers(&self.state.layers().collect::<Vec<_>>()),
            "each open page has its view"
        );
        debug_assert!(
            self.state.forms_match(self.stage.pages.forms.keys()),
            "each form that waits hears once"
        );
        let shows = prefs::get(cx)
            .thread_sections
            .is_visible(Section::Resources);
        if shows != self.state.shows_resources() {
            self.take_quietly(Input::ShowsResources(shows), cx);
        }
        if self.state.lags() {
            self.take_quietly(Input::UpdateEnded(Timestamp::now()), cx);
        }
        self.tell_going_back(cx);
        if let Some(palette) = self.stage.modals.palette.upgrade() {
            // It lists what there is by now.
            palette.update(cx, |_, cx| cx.notify());
        }
        if let Some(files) = &self.stage.modals.files
            && let Some(picker) = files.picker.upgrade()
            && !self.servers().contains(&files.server)
        {
            let gone = tern_connections_view::text::t(cx).server_gone;
            picker.update(cx, |picker, cx| picker.end(gone.into(), cx));
        }
        self.stage
            .conversations
            .pictures
            .keep(&self.state.pictures());
        let shown = self.state.shown();
        if shown != self.shown {
            let Shown {
                half_minutes,
                toolbar,
                context,
                talks,
                controls,
                commands,
                beside,
                accounts,
                adding,
                installing,
                providers,
                trees,
                tools,
                docker,
                archive,
                settings,
                workflows,
                step_agent,
                scheduled,
                task_choices,
                seen,
            } = &shown;
            if *workflows != self.shown.workflows {
                self.show_workflows(workflows.clone(), cx);
            } else if *half_minutes != self.shown.half_minutes {
                self.draw_workflows(cx);
            }
            if *toolbar != self.shown.toolbar {
                self.show_toolbar(toolbar.clone(), cx);
            }
            if *context != self.shown.context && self.thread_panel_shows() {
                // The window draws the panel itself.
                cx.notify();
            }
            let views = self.stage.conversations.views();
            for (view, (talk, before)) in views.iter().zip(talks.iter().zip(&self.shown.talks)) {
                if talk != before {
                    let previews = self.stage.conversations.pictures.named(&talk.previews);
                    view.update(cx, |view, cx| view.show_talk(talk.clone(), previews, cx));
                }
            }
            for (at, pane) in [Pane::Main, Pane::Beside].into_iter().enumerate() {
                if controls[at] != self.shown.controls[at] {
                    self.show_controls(pane, controls[at].as_ref(), cx);
                }
                if commands[at] != self.shown.commands[at] {
                    self.show_commands(pane, commands[at].as_ref(), cx);
                }
            }
            if *beside != self.shown.beside {
                self.show_beside(cx);
            }
            if *accounts != self.shown.accounts || *adding != self.shown.adding {
                self.show_accounts(cx);
            }
            if *installing != self.shown.installing {
                self.show_claude_install(*installing, cx);
            }
            if *providers != self.shown.providers {
                self.show_providers(cx);
            }
            if *trees != self.shown.trees {
                self.show_trees(cx);
            }
            if *tools != self.shown.tools {
                self.show_tools(tools, cx);
            }
            if *docker != self.shown.docker {
                self.show_docker(docker.as_ref(), cx);
            }
            if *archive != self.shown.archive
                && let (Some((_, archive)), Some(page)) = (archive, self.stage.pages.archive())
            {
                page.update(cx, |page, cx| page.show(archive.clone(), cx));
            }
            if *settings != self.shown.settings {
                self.show_settings_page(settings.clone(), cx);
            }
            if *scheduled != self.shown.scheduled {
                self.show_scheduled(cx);
            }
            if *task_choices != self.shown.task_choices {
                self.show_task_choices(cx);
            }
            if *step_agent != self.shown.step_agent {
                self.show_step_agent(cx);
            }
            if *seen != self.shown.seen {
                alerts::dismiss(seen, cx);
            }
            self.shown = shown;
        }
        self.follow_titles(cx);
        let counts = self.counts(cx);
        if counts != self.state.counts() {
            self.take(Input::Counts(counts), cx);
        }
        self.wake_at(self.state.wakes().earliest(), cx);
    }

    /// Sends what comes of `answer` to who waits for `reply`, and nothing where that is `None`.
    pub(super) fn pass_on<T: Send + 'static>(
        answer: impl Future<Output = Option<T>> + Send + 'static,
        reply: oneshot::Sender<T>,
        cx: &App,
    ) {
        let pass = async move {
            if let Some(answer) = answer.await {
                // Who asked can have gone.
                let _ = reply.send(answer);
            }
        };
        cx.background_spawn(pass).detach();
    }

    /// What of the thread panel counts the seconds. Whether that shows goes by the
    /// layout, which the state does not know.
    fn counts(&self, cx: &App) -> Counts {
        Counts {
            limits: self.thread_panel_shows() && self.limits_checked_lately(),
            agents: self.thread_panel_agent_clock(cx),
        }
    }

    /// Wakes the state at `due`, and no longer at the time before.
    fn wake_at(&mut self, due: Instant, cx: &mut Context<Self>) {
        if self.wake.as_ref().is_some_and(|(at, _)| *at == due) {
            return;
        }
        // Never at once, so that a time that does not pass makes no loop.
        let wait = due
            .saturating_duration_since(cx.background_executor().now())
            .max(Duration::from_millis(1));
        let door = self.door.clone();
        let wake = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(wait).await;
            door.enter(&this, cx, |this, cx| {
                this.wake = None;
                this.take(Input::Woke(Timestamp::now()), cx);
            })
            .await;
        });
        self.wake = Some((due, wake));
    }
}
