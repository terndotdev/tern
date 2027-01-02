//! The steps that change the list of accounts and their folders. The window does each on
//! the disk with a copy of the list, one at a time.

use std::path::PathBuf;

use jiff::Timestamp;
use tern_core::{Answer, Asked, Instant};
use tern_providers::claude_accounts::{AccountError, Accounts, Home};
use tern_providers::claude_auto_switch::{Run, Why};
use tern_providers::provider_settings::{self, Service};

use super::super::{Out, State};
use super::{AccountRequest, Save, ask, log};

/// What the window does to the list, and to the folders.
#[derive(Debug)]
pub enum AccountStep {
    /// Makes a folder for an account, which shares from the default home.
    MakeFolder {
        default_home: PathBuf,
    },
    /// Keeps the account that `folder` is signed in to. One that is kept already keeps
    /// its own folder, and this one is signed out with `binary` and goes.
    Keep {
        folder: String,
        binary: String,
    },
    /// The same for a sign-in that was stopped, whose folder may name no account. Then
    /// it goes.
    Settle {
        folder: String,
        binary: String,
    },
    /// Sees that `folder`, which Claude runs in and the user signed in to again, is still
    /// the one of `account`. Another account is signed out of it with `binary`.
    KeepAccountIn {
        folder: String,
        account: String,
        binary: String,
    },
    /// Readies the folder of the account `to`, for Claude to run there and no longer
    /// with `active`.
    Switch {
        to: String,
        active: Option<String>,
        default_home: PathBuf,
    },
    Move {
        account: String,
        slot: usize,
    },
    Rename {
        account: String,
        label: String,
    },
    /// Signs the folder of the account out with `binary`, then removes it and forgets
    /// the account.
    Remove {
        account: String,
        active: Option<String>,
        binary: String,
    },
}

/// What a step came to.
#[derive(Debug, PartialEq, Eq)]
pub enum Stepped {
    /// The name of the folder that was made.
    Made(String),
    /// The account that was kept.
    Kept(String),
    /// The home that Claude is to run in.
    Ready(Home),
    Done,
}

/// The list after a step, also one that failed on its way.
pub type StepEnd = (Accounts, Result<Stepped, AccountError>);

pub(super) struct UnderWay {
    asked: Asked<StepEnd>,
    then: Then,
}

/// What follows a step.
enum Then {
    /// The sign-in of the account that is added begins in the folder.
    SignIn,
    /// The account that was added in this folder is kept.
    Keep(String),
    /// The account of a stopped sign-in may be kept.
    Settle,
    /// The servers look at the sign-in that the user renewed where Claude runs.
    Recheck,
    /// Claude runs with `to`, and `resume` goes on there.
    Switch {
        to: String,
        resume: Vec<Run>,
        why: Why,
    },
    Move,
    Rename,
    Remove(String),
}

/// A step that must not be dropped, though another is under way.
pub(super) enum Waiting {
    Keep { folder: String, binary: String },
    Settle { folder: String, binary: String },
    KeepAccountIn(SignedInHere),
}

/// The folder of an account that Claude runs in, which the user signed in to again.
pub(super) struct SignedInHere {
    pub(super) folder: String,
    pub(super) account: String,
    pub(super) binary: String,
}

impl State {
    /// Has the window do `step`, unless another is under way or there is no list yet: the
    /// controls wait for that, so nobody asks for one then.
    fn start_step(&mut self, step: AccountStep, then: Then, out: &mut Out) {
        let claude = self.window.claude_mut();
        let Some(list) = claude.list.as_ref().filter(|_| claude.step.is_none()) else {
            return;
        };
        let list = Box::new(list.clone());
        let (asked, ticket) = Asked::new();
        claude.step = Some(UnderWay { asked, then });
        claude.error = None;
        ask(AccountRequest::Step { list, step, ticket }, out);
    }

    /// Does `step` once no other is under way.
    pub(super) fn step_when_free(&mut self, step: Waiting, out: &mut Out) {
        self.window.claude_mut().waiting.push_back(step);
        self.next_step(out);
    }

    /// Starts the first step that waits, if it can.
    pub(super) fn next_step(&mut self, out: &mut Out) {
        let claude = self.window.claude_mut();
        if claude.step.is_some() || claude.list.is_none() {
            return;
        }
        let (step, then) = match claude.waiting.pop_front() {
            Some(Waiting::Keep { folder, binary }) => {
                let then = Then::Keep(folder.clone());
                (AccountStep::Keep { folder, binary }, then)
            }
            Some(Waiting::Settle { folder, binary }) => {
                (AccountStep::Settle { folder, binary }, Then::Settle)
            }
            Some(Waiting::KeepAccountIn(here)) => {
                let SignedInHere {
                    folder,
                    account,
                    binary,
                } = here;
                let step = AccountStep::KeepAccountIn {
                    folder,
                    account,
                    binary,
                };
                (step, Then::Recheck)
            }
            None => return,
        };
        self.start_step(step, then, out);
    }

    /// Takes in how a step ended, does what follows it, then starts the one that waits.
    pub(super) fn step_ended(
        &mut self,
        answer: Answer<StepEnd>,
        now: Instant,
        time: Timestamp,
        out: &mut Out,
    ) {
        let claude = self.window.claude_mut();
        let ended = claude
            .step
            .as_ref()
            .and_then(|step| step.asked.open(answer));
        let Some(ended) = ended else {
            return;
        };
        let Some(UnderWay { then, .. }) = claude.step.take() else {
            return;
        };
        let result = match ended {
            Ok((mut list, result)) => {
                if let Some(current) = &claude.list {
                    list.keep_readings(current);
                }
                claude.list = Some(list);
                result
            }
            Err(reason) => Err(AccountError::Failed(reason)),
        };
        match result {
            Ok(stepped) => self.follow_step(then, stepped, (now, time), out),
            Err(error) => self.step_failed(&then, error, (now, time), out),
        }
        self.next_step(out);
    }

    fn follow_step(
        &mut self,
        then: Then,
        stepped: Stepped,
        (now, time): (Instant, Timestamp),
        out: &mut Out,
    ) {
        match (then, stepped) {
            (Then::SignIn, Stepped::Made(folder)) => self.folder_made(folder, time, out),
            (Then::Keep(folder), Stepped::Kept(account)) => {
                let claude = self.window.claude_mut();
                // The user may be adding another one by now.
                if let Some(adding) = &mut claude.adding
                    && adding.is_in(&folder)
                {
                    adding.kept();
                }
                log(format!("added {}", claude.name(&account)), out);
                self.reread_limits(now, time, out);
            }
            (Then::Settle, Stepped::Kept(_) | Stepped::Done) => {
                self.reread_limits(now, time, out);
            }
            (Then::Recheck, Stepped::Done) => self.recheck_sign_ins(out),
            (Then::Switch { to, resume, why }, Stepped::Ready(home)) => {
                self.run_claude_in(&home, to, resume, why, (now, time), out);
            }
            (Then::Move, Stepped::Done) => {
                let claude = self.window.claude_mut();
                if let Some(list) = &claude.list {
                    claude.switching.reordered(list, time);
                }
            }
            (Then::Remove(account), Stepped::Done) => {
                log(format!("removed {account}"), out);
                let claude = self.window.claude_mut();
                claude.checks.forget(&account);
                claude.asked.remove(&account);
            }
            (Then::Rename, Stepped::Done) => {}
            // The window answers each step with its own result.
            (
                Then::SignIn
                | Then::Keep(_)
                | Then::Settle
                | Then::Recheck
                | Then::Switch { .. }
                | Then::Move
                | Then::Remove(_)
                | Then::Rename,
                other,
            ) => debug_assert!(false, "a step came to {other:?}"),
        }
    }

    fn step_failed(
        &mut self,
        then: &Then,
        error: AccountError,
        (now, time): (Instant, Timestamp),
        out: &mut Out,
    ) {
        let claude = self.window.claude_mut();
        claude.error = Some(error.clone());
        match then {
            Then::SignIn => {
                log(format!("making an account folder failed: {error:?}"), out);
                claude.adding = None;
            }
            Then::Keep(folder) => {
                log(format!("keeping an added account failed: {error:?}"), out);
                claude.adding.take_if(|adding| adding.is_in(folder));
                self.reread_limits(now, time, out);
            }
            Then::Settle => {}
            Then::Recheck => {
                log(format!("signing in again failed: {error:?}"), out);
                self.recheck_sign_ins(out);
            }
            Then::Switch { .. } | Then::Move | Then::Rename | Then::Remove(_) => {
                log(format!("an account step failed: {error:?}"), out);
            }
        }
    }

    pub(super) fn make_folder(&mut self, out: &mut Out) {
        let Some(homes) = self.window.claude().homes() else {
            return;
        };
        let default_home = homes.default_dir();
        self.start_step(AccountStep::MakeFolder { default_home }, Then::SignIn, out);
    }

    /// Switches Claude to the account `to`, and resumes `resume` once the servers run it
    /// there. Claude moves to the account's folder through the instances' home: each turn
    /// running finishes where it started, and the next one runs in the new folder.
    pub(super) fn switch_account(&mut self, to: String, resume: Vec<Run>, why: Why, out: &mut Out) {
        let claude = self.window.claude();
        let Some(homes) = claude.homes() else {
            return;
        };
        let step = AccountStep::Switch {
            to: to.clone(),
            active: claude.signed_in.clone(),
            default_home: homes.default_dir(),
        };
        self.start_step(step, Then::Switch { to, resume, why }, out);
    }

    fn run_claude_in(
        &mut self,
        home: &Home,
        to: String,
        resume: Vec<Run>,
        why: Why,
        (now, time): (Instant, Timestamp),
        out: &mut Out,
    ) {
        if let Err(error) = self.write_claude_home(home, time, out) {
            log(format!("switching failed: {error:?}"), out);
            self.window.claude_mut().error = Some(error);
            return;
        }
        let claude = self.window.claude_mut();
        if let Some(list) = &claude.list {
            ask(Save::List(Box::new(list.clone())).into(), out);
        }
        log(format!("switched to {} ({why:?})", claude.name(&to)), out);
        let left = claude.signed_in.replace(to.clone());
        self.recheck_sign_ins(out);
        self.claude_switched(&to, left.as_deref(), resume, why, (now, time), out);
    }

    /// Has every Claude instance on the servers here that runs in the accounts' homes run
    /// in `home`, so each session's next turn runs there, and notes it as the home in use
    /// until their settings show it.
    fn write_claude_home(
        &mut self,
        home: &Home,
        time: Timestamp,
        out: &mut Out,
    ) -> Result<(), AccountError> {
        // None of its servers is on this computer without one either.
        let homes = self.window.claude().homes();
        let homes = homes.ok_or(AccountError::NoServer)?;
        let path = homes.home_path(home)?;
        let mut wrote = false;
        for (_, server) in self.local_servers() {
            let Some(config) = server.config().filter(|_| server.is_connected()) else {
                continue;
            };
            for provider in homes.instances(config) {
                let instance = provider.instance_id.clone();
                let saved = config.settings.provider_instances.get(&instance);
                let driver = Service::Claude.driver();
                let settings = provider_settings::with_home_path(saved, driver, path.as_deref());
                let server = server.id();
                let save = AccountRequest::SaveInstance {
                    server,
                    instance,
                    settings,
                };
                ask(save, out);
                wrote = true;
            }
        }
        if !wrote {
            return Err(AccountError::NoServer);
        }
        let claude = self.window.claude_mut();
        // Kept, so the folder in use is known at the next launch before a server sends
        // its settings.
        if let Some(list) = &mut claude.list {
            list.home_in_use.clone_from(&path);
        }
        claude.home_written.wrote(path, time);
        Ok(())
    }

    /// Moves an account in the user's order. That applies from the next switch: moving
    /// never switches.
    pub(super) fn move_account(&mut self, account: String, slot: usize, out: &mut Out) {
        self.start_step(AccountStep::Move { account, slot }, Then::Move, out);
    }

    pub(super) fn rename_account(&mut self, account: String, label: String, out: &mut Out) {
        self.start_step(AccountStep::Rename { account, label }, Then::Rename, out);
    }

    /// Forgets an account. Neither the one in use nor the default one can be removed, nor
    /// one that a turn from before a switch still runs on.
    pub(super) fn remove_account(&mut self, account: String, out: &mut Out) {
        let binary = self.claude_binary();
        let is_run_on = self.has_run_left_on(&account);
        let claude = self.window.claude_mut();
        if is_run_on {
            claude.error = Some(AccountError::StillRunning);
            return;
        }
        let step = AccountStep::Remove {
            account: account.clone(),
            active: claude.signed_in.clone(),
            binary,
        };
        self.start_step(step, Then::Remove(account), out);
    }
}
