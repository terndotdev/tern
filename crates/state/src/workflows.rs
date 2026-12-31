//! The workflow runs of each server, the threads its agents started, and what the user does
//! with them on the page of the workflows, which is of the server on screen. What follows
//! from what for one server is in `tern_scheduled`.

use std::collections::{HashMap, HashSet};

use tern_connections::servers::{ServerKey, ServerRun};
use tern_core::command::delete_thread;
use tern_core::{Kept, Unique};
use tern_notifications::workflows::{News, Waiting, steps};
use tern_notifications::{coordination as workers, mutes::Mutes};
use tern_protocol::ids::{ThreadId, WorkflowQuestionId, WorkflowRunId, WorkflowTriggerId};
use tern_protocol::server::ServerConfig;
use tern_protocol::shell::WorkflowOrigin;
use tern_providers::models::ModelChoice;
use tern_scheduled::coordination::{self, Coordination, CoordinationEvent};
use tern_scheduled::workflows::launch::{Startable, Unready};
use tern_scheduled::workflows::server::{self, Answer, Answered};
use tern_scheduled::workflows::state::agents::AgentEditing;
use tern_scheduled::workflows::state::library::{Browsing, Sample};
use tern_scheduled::workflows::state::{CommandId, OpenRun, Workflows};
use tern_scheduled::workflows::{Command, ConnectionStatus, Done, Failure, Filter, WorkflowEvent};

use super::{
    Effect, Layer, Link, Out, PickedStep, Request, Server, ServerId, State, StepAgentPick,
};

/// What becomes of the workflows of a server. Where it does not name one, it is that of the
/// server on screen.
pub enum WorkflowsChange {
    /// The server says this of its runs.
    Came {
        server: ServerId,
        event: WorkflowEvent,
    },
    /// The server says this of the threads its agents started.
    WorkersCame {
        server: ServerId,
        event: CoordinationEvent,
    },
    /// What a [`Request::Workflows`] came to.
    Answered {
        server: ServerId,
        answer: Answered,
    },
    /// The page has this run open, or none.
    OpenRun(Option<WorkflowRunId>),
    /// The page has the run of this step open, with the step picked.
    OpenStep(WorkflowOrigin),
    /// The page has the workers of this coordinator open.
    OpenWorkers(ThreadId),
    PickStep(Option<String>),
    /// Asks again for what the server failed to send.
    Reload,
    LoadOlder,
    FollowDefinitions,
    FollowSchedules,
    /// What the user does in the library.
    Browse(Browsing),
    WriteReason {
        question: WorkflowQuestionId,
        reason: String,
    },
    EditAgent(AgentEditing),
    /// The user picks this in the model picker that was shown for this step.
    PickAgent {
        step: PickedStep,
        pick: StepAgentPick,
    },
    Act(RunAct),
    /// Puts away why this command came to nothing, which the user knows by now.
    Dismiss {
        server: ServerId,
        command: CommandId,
    },
    /// A form of the page asks this, and hears what came of it by its number, once
    /// ([`Effect::FormAnswered`]).
    Form {
        form: Unique,
        asks: FormAsks,
    },
}

/// What the user has a server do.
pub enum RunAct {
    Answer {
        question: WorkflowQuestionId,
        choice: String,
    },
    Resume(WorkflowRunId),
    Pause(WorkflowRunId),
    Cancel(WorkflowRunId),
    Pin {
        run: WorkflowRunId,
        pinned: bool,
    },
    Rename {
        run: WorkflowRunId,
        title: String,
    },
    /// These threads of its steps go with it, once it is gone.
    Delete {
        run: WorkflowRunId,
        threads: Vec<ThreadId>,
    },
    /// Gives the steps the agent that was picked for them.
    ChangeAgents,
    /// By the hash of what the user read.
    Approve(String),
    RemoveDefinition(String),
    SwitchSchedule {
        trigger: WorkflowTriggerId,
        on: bool,
    },
    DeleteSchedule(WorkflowTriggerId),
}

pub enum FormAsks {
    /// What this workflow takes, for the user to fill in.
    WhatItTakes(String),
    Do(Box<Command>),
}

/// What a form hears.
#[derive(Debug, PartialEq)]
pub enum FormAnswer {
    Takes(Result<Startable, Unready>),
    Done(Result<Done, Failure>),
}

/// What of a server the page shows. Another one is not the same though all of it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WorkflowsAsOf {
    server: ServerId,
    runs: Unique,
    workers: Unique,
}

/// What a server said of its workflows and what the user asked of them.
pub(super) struct OfWorkflows {
    runs: Kept<Workflows>,
    /// The threads its agents started, and the coordinator of theirs that is open.
    workers: Kept<Coordination>,
    /// The forms that wait for what a workflow takes.
    asked: HashSet<Unique>,
    /// Those that wait for what came of a command.
    sent: HashMap<CommandId, Unique>,
    /// The threads that go once this command deleted their run.
    deletes: HashMap<CommandId, Vec<ThreadId>>,
}

impl OfWorkflows {
    pub(super) fn new() -> Self {
        Self {
            runs: Kept::default(),
            workers: Kept::default(),
            asked: HashSet::new(),
            sent: HashMap::new(),
            deletes: HashMap::new(),
        }
    }

    pub(super) fn link(&mut self, link: &Link) {
        let status = match link {
            Link::Connecting => ConnectionStatus::Connecting,
            Link::Connected => ConnectionStatus::Connected,
            Link::Disconnected(reason) => ConnectionStatus::Disconnected(reason.clone()),
            Link::Unencrypted => ConnectionStatus::Unencrypted,
        };
        self.runs.change().status(&status);
        self.workers.change().status(&status);
    }

    pub(super) fn configure(&mut self, config: &ServerConfig) {
        self.runs.change().config(config);
        self.workers.change().config(config);
    }

    /// What needs the user of the runs, or `None` while the server has not said.
    fn waiting(&self) -> Option<Vec<Waiting>> {
        let runs = self.runs.get();
        runs.has_runs().then(|| {
            let listed = runs.list(Filter::NeedsYou).into_iter();
            let waiting = listed.map(|listed| Waiting::new(listed.run, &listed.questions));
            waiting.collect()
        })
    }

    fn forms(&self) -> impl Iterator<Item = Unique> {
        self.asked.iter().chain(self.sent.values()).copied()
    }
}

impl Server {
    pub fn workflows(&self) -> &Workflows {
        self.of_workflows().runs.get()
    }

    /// The threads its agents started, by the coordinator.
    pub fn coordination(&self) -> &Coordination {
        self.of_workflows().workers.get()
    }

    /// What is new of the runs, and of what the agents of their steps ask.
    fn news_of_runs(&mut self, key: &ServerKey, muted: &Mutes, out: &mut Out) {
        let waiting = self.of_workflows().waiting();
        out.tell(key, self.observe_runs(waiting));
        self.news_of_steps(key, muted, out);
    }

    /// What is new of the agents of the steps alone. The server's threads say what they ask,
    /// not its runs.
    pub(super) fn news_of_steps(&mut self, key: &ServerKey, muted: &Mutes, out: &mut Out) {
        let runs = self.of_workflows().runs.get();
        // A run on another server is not this one's to tell of, nor to mute.
        let run = |origin: &WorkflowOrigin| {
            let environment = runs.environment();
            let is_here = environment.is_none_or(|here| here == origin.environment_id);
            runs.run(&origin.run_id).filter(|_| is_here)
        };
        let is_muted =
            |run: &WorkflowRunId| muted.contains(&ServerRun::new(key.clone(), run.clone()).key());
        let threads = runs.has_runs().then_some(&self.shell().threads[..]);
        let asks = threads.map(|threads| steps::asks(threads, run, is_muted));
        out.tell(key, self.observe_steps(asks));
    }

    fn news_of_workers(&mut self) -> News {
        let asks = self.coordination().threads().map(workers::asks);
        self.observe_workers(asks)
    }
}

impl State {
    pub(super) fn change_workflows(&mut self, change: WorkflowsChange) -> Out {
        let mut out = Out::nothing();
        match change {
            WorkflowsChange::Came { server, event } => self.runs_came(server, event, &mut out),
            WorkflowsChange::WorkersCame { server, event } => {
                if let Some((key, server)) = self.keyed_mut(server) {
                    server.of_workflows_mut().workers.change().receive(event);
                    out.tell(&key, server.news_of_workers());
                }
            }
            WorkflowsChange::Answered { server, answer } => {
                self.workflows_answered(server, answer, &mut out);
            }
            WorkflowsChange::OpenRun(run) => self.follow_run(run, &mut out),
            WorkflowsChange::OpenStep(step) => {
                self.follow_run(Some(step.run_id), &mut out);
                self.change_runs(|runs| runs.pick_step(Some(step.step)));
            }
            WorkflowsChange::OpenWorkers(coordinator) => {
                self.follow_run(None, &mut out);
                if let Some(server) = self.servers.active_mut() {
                    let workers = &mut server.of_workflows_mut().workers;
                    workers.change().open(Some(coordinator));
                }
            }
            WorkflowsChange::PickStep(step) => {
                self.change_runs(|runs| runs.pick_step(step));
            }
            WorkflowsChange::Reload => {
                self.ask_runs(server::reload, &mut out);
                if let Some(server) = self.servers.active_mut() {
                    let id = server.id();
                    let workers = server.of_workflows_mut().workers.change();
                    out.ask_workflows(id, coordination::reload(workers));
                }
            }
            WorkflowsChange::LoadOlder => self.ask_runs(server::load_older, &mut out),
            WorkflowsChange::FollowDefinitions => {
                self.ask_runs(server::follow_definitions, &mut out);
            }
            WorkflowsChange::FollowSchedules => self.ask_runs(server::follow_triggers, &mut out),
            WorkflowsChange::Browse(browsing) => {
                let sample = self.workflow_sample();
                self.ask_runs(
                    |runs| server::browse(runs, browsing, sample.as_ref()),
                    &mut out,
                );
            }
            WorkflowsChange::WriteReason { question, reason } => {
                self.change_runs(|runs| runs.write_reason(&question, reason));
            }
            WorkflowsChange::EditAgent(editing) => {
                self.change_runs(|runs| runs.edit_agent(editing));
            }
            WorkflowsChange::PickAgent { step, pick } => self.pick_step_agent(&step, pick),
            WorkflowsChange::Act(act) => self.act_on_runs(act, &mut out),
            WorkflowsChange::Dismiss { server, command } => {
                if let Some(server) = self.server_mut(server) {
                    let runs = server.of_workflows_mut().runs.change();
                    runs.dismiss(command);
                }
            }
            WorkflowsChange::Form { form, asks } => self.form_asks(form, asks, &mut out),
        }
        out
    }

    /// Changes the runs of the server on screen.
    pub(super) fn change_runs(&mut self, change: impl FnOnce(&mut Workflows)) {
        if let Some(server) = self.servers.active_mut() {
            change(server.of_workflows_mut().runs.change());
        }
    }

    /// The same, and asks the server for what that calls for.
    fn ask_runs(
        &mut self,
        change: impl FnOnce(&mut Workflows) -> Option<server::Request>,
        out: &mut Out,
    ) {
        if let Some(server) = self.servers.active_mut() {
            let asked = change(server.of_workflows_mut().runs.change());
            out.ask_workflows(server.id(), asked);
        }
    }

    fn runs_came(&mut self, server: ServerId, event: WorkflowEvent, out: &mut Out) {
        let Some((key, server)) = self.keyed_mut(server) else {
            return;
        };
        let runs = server.of_workflows_mut().runs.change();
        runs.receive(event);
        let asked = server::recheck(runs);
        out.ask_workflows(server.id(), asked);
        self.tell_of_runs(&key, out);
        self.read_library_of(&key, out);
    }

    /// Tells what is new of the runs of the server at `key`, whichever is on screen.
    pub(super) fn tell_of_runs(&mut self, key: &ServerKey, out: &mut Out) {
        if let Some(server) = self.servers.get_mut(key) {
            server.news_of_runs(key, self.window.muted(), out);
        }
    }

    /// The server at `key` said what it can do.
    pub(super) fn workflows_configured(&mut self, key: &ServerKey, out: &mut Out) {
        self.tell_of_runs(key, out);
        if let Some(server) = self.servers.get_mut(key) {
            out.tell(key, server.news_of_workers());
        }
        self.read_library_of(key, out);
    }

    /// Notes what the user muted. What the agent of a step asks goes by its run, which can be
    /// one of these.
    pub(super) fn mute(&mut self, muted: Mutes, out: &mut Out) {
        self.window.mute(muted);
        let keys: Vec<ServerKey> = self.servers.keys().cloned().collect();
        for key in keys {
            if let Some(server) = self.servers.get_mut(&key) {
                server.news_of_steps(&key, self.window.muted(), out);
            }
        }
    }

    /// Reads the workflow that is open in the library, unless it was read. What to ask can
    /// depend on anything that the server at `key` just sent.
    pub(super) fn read_library_of(&mut self, key: &ServerKey, out: &mut Out) {
        if self.servers.is_active(key) && self.is_open(Layer::Workflows) {
            let sample = self.workflow_sample();
            self.ask_runs(|runs| server::read(runs, sample.as_ref()), out);
        }
    }

    /// A project of the server on screen with the models that can run there, which the plans
    /// of tern's own workflows are asked with.
    fn workflow_sample(&mut self) -> Option<Sample> {
        // They can be of a config that just came.
        self.servers.active_mut()?.work_out_models();
        let server = self.servers.active()?;
        let projects = server.shell().projects.iter();
        let project = projects
            .filter(|project| project.archived_at.is_none())
            .min_by_key(|project| server.is_no_project(project))?;
        let models: Vec<_> = self.models().iter().map(ModelChoice::selection).collect();
        (!models.is_empty()).then(|| Sample {
            project: project.id.clone(),
            models,
        })
    }

    /// Follows the steps of `run` in place of what was open on the page, or of none.
    fn follow_run(&mut self, run: Option<WorkflowRunId>, out: &mut Out) {
        let Some(server) = self.servers.active_mut() else {
            return;
        };
        let id = server.id();
        let OfWorkflows { runs, workers, .. } = server.of_workflows_mut();
        workers.change().open(None);
        if run.is_some() || runs.get().open_run().is_some() {
            out.ask_workflows(id, Some(server::open(runs.change(), run)));
        }
    }

    /// Lets go of what is open on the page.
    pub(super) fn let_go_of_workflows(&mut self, out: &mut Out) {
        self.follow_run(None, out);
        // Nothing that is left is read.
        self.change_runs(|runs| runs.browse(Browsing::Leave));
    }

    fn act_on_runs(&mut self, act: RunAct, out: &mut Out) {
        let Some(server) = self.servers.active_mut() else {
            return;
        };
        let id = server.id();
        let of = server.of_workflows_mut();
        let runs = of.runs.change();
        let mut threads = Vec::new();
        let command = match act {
            RunAct::Answer { question, choice } => runs.answer(&question, &choice),
            RunAct::Resume(run) => runs.resume(&run),
            RunAct::Pause(run) => runs.pause(&run),
            RunAct::Cancel(run) => runs.cancel(&run),
            RunAct::Pin { run, pinned } => runs.pin(&run, pinned),
            RunAct::Rename { run, title } => runs.rename(&run, &title),
            RunAct::Delete { run, threads: its } => {
                threads = its;
                runs.delete(&run)
            }
            RunAct::ChangeAgents => runs.change_agents(),
            RunAct::Approve(hash) => runs.approve(&hash),
            RunAct::RemoveDefinition(name) => runs.remove_definition(&name),
            RunAct::SwitchSchedule { trigger, on } => runs.switch_schedule(&trigger, on),
            RunAct::DeleteSchedule(trigger) => runs.delete_schedule(&trigger),
        };
        let sent = command.and_then(|command| server::send(runs, command));
        if let Some((command, request)) = sent {
            if !threads.is_empty() {
                of.deletes.insert(command, threads);
            }
            out.ask_workflows(id, Some(request));
        }
    }

    fn form_asks(&mut self, form: Unique, asks: FormAsks, out: &mut Out) {
        let sample = self.workflow_sample();
        let server = self.servers.active_mut();
        let of = server.map(|server| (server.id(), server.of_workflows_mut()));
        let refused = match (asks, of) {
            (FormAsks::WhatItTakes(workflow), Some((id, of))) => {
                match server::startable(of.runs.get(), form, &workflow, sample.as_ref()) {
                    Ok(request) => {
                        of.asked.insert(form);
                        return out.ask_workflows(id, Some(request));
                    }
                    Err(unready) => FormAnswer::Takes(Err(unready)),
                }
            }
            (FormAsks::Do(command), Some((id, of))) => {
                if let Some((command, request)) = server::send(of.runs.change(), *command) {
                    of.sent.insert(command, form);
                    return out.ask_workflows(id, Some(request));
                }
                FormAnswer::Done(Err(Failure::Offline))
            }
            (FormAsks::WhatItTakes(_), None) => {
                FormAnswer::Takes(Err(Unready::Failed(Failure::Offline)))
            }
            (FormAsks::Do(_), None) => FormAnswer::Done(Err(Failure::Offline)),
        };
        let answer = Box::new(refused);
        out.effects.push(Effect::FormAnswered { form, answer });
    }

    fn workflows_answered(&mut self, server: ServerId, answer: Answered, out: &mut Out) {
        let Some((key, server)) = self.keyed_mut(server) else {
            return;
        };
        let of = server.of_workflows_mut();
        match answer {
            Answered::Older(page) => of.runs.change().take_older(page),
            Answered::Read(reading) => of.runs.change().take_read(reading),
            Answered::Startable { form, result } => {
                if of.asked.remove(&form) {
                    let answer = Box::new(FormAnswer::Takes(result));
                    out.effects.push(Effect::FormAnswered { form, answer });
                }
            }
            Answered::Sent(answer) => match of.sent.remove(&answer.command) {
                Some(form) => {
                    let done = of.runs.change().finish_asked(answer);
                    let answer = Box::new(FormAnswer::Done(done));
                    out.effects.push(Effect::FormAnswered { form, answer });
                }
                None => self.act_answered(&key, answer, out),
            },
        }
    }

    /// The server at `key` answered what the user had it do.
    fn act_answered(&mut self, key: &ServerKey, answer: Answer, out: &mut Out) {
        let is_active = self.servers.is_active(key);
        let Some(server) = self.servers.get_mut(key) else {
            return;
        };
        let (id, command) = (server.id(), answer.command);
        let of = server.of_workflows_mut();
        let runs = of.runs.change();
        let deletes = of.deletes.remove(&command);
        let mut commands = runs.commands().iter();
        let sent = commands.find(|sent| sent.id() == command);
        let run = sent.and_then(|sent| sent.command().run()).cloned();
        match runs.finish(answer) {
            Some(done) => {
                let threads = deletes.into_iter().flatten();
                let threads = threads.map(|thread| Request::Dispatch {
                    server: id,
                    command: Box::new(delete_thread(thread)),
                });
                out.requests.extend(threads);
                let is_open = runs.open_run().map(OpenRun::id) == run.as_ref();
                if done == Done::Deleted && is_open && is_active {
                    self.follow_run(None, out);
                }
            }
            // Its server can have become another one, which knows nothing of it.
            None if runs.commands().iter().any(|sent| sent.id() == command) => {
                let failed = Effect::WorkflowActFailed {
                    server: id,
                    command,
                };
                out.effects.push(failed);
            }
            None => {}
        }
        self.tell_of_runs(key, out);
    }

    /// The window is about to let go of the server at `key`, if it follows one, so nothing
    /// more comes for the forms that wait for that.
    pub(super) fn end_forms_of(&mut self, key: &ServerKey, out: &mut Out) {
        let Some(server) = self.servers.get_mut(key) else {
            return;
        };
        let OfWorkflows { asked, sent, .. } = server.of_workflows_mut();
        let takes = asked.drain().map(|form| {
            (
                form,
                FormAnswer::Takes(Err(Unready::Failed(Failure::Offline))),
            )
        });
        // The server may have done it.
        let done = sent
            .drain()
            .map(|(_, form)| (form, FormAnswer::Done(Err(Failure::Unanswered))));
        let answers = takes.chain(done).map(|(form, answer)| {
            let answer = Box::new(answer);
            Effect::FormAnswered { form, answer }
        });
        out.effects.extend(answers);
    }

    /// Whether the forms of the page that wait for an answer are those of `held`.
    pub fn forms_match<'a>(&self, held: impl Iterator<Item = &'a Unique>) -> bool {
        let servers = self.servers.iter();
        let waiting: HashSet<Unique> = servers
            .flat_map(|(_, server)| server.of_workflows().forms())
            .collect();
        waiting == held.copied().collect()
    }

    /// The workflows of the server on screen.
    pub fn workflows(&self) -> Option<&Workflows> {
        self.servers.active().map(Server::workflows)
    }

    /// The threads that the agents of the server on screen started.
    pub fn coordination(&self) -> Option<&Coordination> {
        self.servers.active().map(Server::coordination)
    }

    pub(super) fn workflows_as_of(&self) -> Option<WorkflowsAsOf> {
        let server = self.servers.active()?;
        let of = server.of_workflows();
        Some(WorkflowsAsOf {
            server: server.id(),
            runs: of.runs.revision(),
            workers: of.workers.revision(),
        })
    }
}

impl Out {
    fn ask_workflows(
        &mut self,
        server: ServerId,
        asked: impl IntoIterator<Item = server::Request>,
    ) {
        let asked = asked.into_iter();
        self.requests
            .extend(asked.map(|request| Request::Workflows { server, request }));
    }
}
