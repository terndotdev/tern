//! The usage limits of a server's providers: when it reads them again, and the question
//! whether it may read them at all.

use std::time::Duration;

use jiff::Timestamp;
use tern_core::{Instant, Unique};
use tern_protocol::server::UpdateSettingsInput;
use tern_providers::usage_access::{Ask, Subject};
use tern_providers::usage_comparison::Reports;
use tern_providers::usage_limits::{self, LimitsRefresh};

use super::super::{Out, Request, ServerId, State};
use super::Server;

/// What becomes of them.
pub enum LimitsChange {
    /// The user has the server on screen read them again.
    Refresh,
    /// The server ended a read.
    Refreshed {
        server: ServerId,
        result: Result<(), String>,
    },
    /// The user is about to be asked whether the server may read the usage of `subject`.
    /// They are only if [`State::asks_access`] then.
    AskAccess {
        server: ServerId,
        question: AccessId,
        subject: Subject,
    },
    /// They agreed.
    Allowed {
        server: ServerId,
        question: AccessId,
    },
}

/// What the state asks a server about them.
pub enum LimitsRequest {
    /// To read them again. Its end comes as [`LimitsChange::Refreshed`].
    Refresh,
    /// To save that it may read a provider's usage, on the connection that the user was
    /// asked `question` for and no other.
    Allow {
        question: AccessId,
        input: Box<UpdateSettingsInput>,
    },
}

/// A question to the user whether a server may read a provider's usage.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AccessId(Unique);

impl AccessId {
    pub fn fresh() -> Self {
        Self(Unique::fresh())
    }
}

/// A question that counts for as long as the connection it is asked for, and what it is
/// about is as the user reviews it.
pub(in super::super) struct Access {
    question: AccessId,
    ask: Ask,
}

/// What of the limits outlives a connection.
pub(super) struct Limits {
    /// As the server sent them, before the windows that reset since are shown empty.
    reports: Reports,
    refresh: LimitsRefresh,
    /// When the next window resets. It goes on while the connection is down.
    reset: Option<Reset>,
}

struct Reset {
    at: Timestamp,
    /// When to read them again for it, by the clock the window waits by.
    due: Instant,
}

impl Limits {
    pub(super) fn new() -> Self {
        Self {
            reports: Reports::default(),
            refresh: LimitsRefresh::default(),
            reset: None,
        }
    }
}

impl Server {
    /// The limits as it sent them last, by provider instance.
    pub fn usage_reports(&self) -> &Reports {
        &self.limits.reports
    }

    /// Whether it reads the limits again for the user.
    pub fn reads_limits(&self) -> bool {
        self.limits.refresh.is_shown()
    }

    /// Notes what it sent, and ends the question about access that is void by it.
    pub(super) fn note_limits(&mut self) {
        let Some(config) = self.config.get() else {
            return;
        };
        let providers = config.providers.iter();
        let reports = providers.filter_map(|provider| {
            let limits = provider.usage_limits.clone()?;
            Some((provider.instance_id.clone(), limits))
        });
        self.limits.reports = reports.collect();
        self.check_access();
    }

    /// Ends the question about access once what the user reviews of it is another. It goes
    /// as that comes: a provider that is removed and made again must not bring it back.
    pub(super) fn check_access(&mut self) {
        if let (Some(connected), Some(config)) = (&mut self.connected, self.config.get()) {
            connected.access_mut().take_if(|access| {
                let ask = &access.ask;
                !(ask.unchanged(&config.settings) && ask.still_needed(&config.providers))
            });
        }
    }

    /// Whether it is to read the limits now that something may show them. Not when that
    /// was done a short while ago, as upstream's usage page does when it opens.
    pub(in super::super) fn read_shown_limits(&mut self, now: Instant) -> bool {
        self.is_connected() && self.limits.refresh.start_automatic(now)
    }

    /// Whether it is to read them for the user.
    fn read_asked_limits(&mut self) -> bool {
        self.is_connected() && self.limits.refresh.start()
    }

    /// Takes in the limits it sent: shows the windows whose reset time has come as reset,
    /// since the numbers they carry are no longer true, and readies the read that follows
    /// the next reset. Tells whether it is to read them now.
    fn limits_came(&mut self, now: Instant, time: Timestamp) -> bool {
        let reads = self.plan_read(now);
        let Some(config) = self.config.change() else {
            return reads;
        };
        usage_limits::clear_passed_resets(&mut config.providers, time);
        let planned = self.limits.reset.as_ref().map(|reset| reset.at);
        let next = usage_limits::scheduled_reset(&config.providers, time, planned);
        if next != planned {
            self.limits.reset = next.map(|at| {
                let wait = Duration::try_from(at.duration_since(time)).unwrap_or_default();
                let due = now + wait + usage_limits::AFTER_RESET;
                Reset { at, due }
            });
        }
        reads
    }

    /// Whether it is to read them now for a window that reset, which it is as soon as the
    /// connection and any earlier read allow. Else it plans the periodic read, also for a
    /// server off screen.
    fn plan_read(&mut self, now: Instant) -> bool {
        let Some(connected) = &mut self.connected else {
            return false;
        };
        let refresh = &mut self.limits.refresh;
        if refresh.start_at_reset() {
            connected.plan_read(None);
            return true;
        }
        if self.config.get().is_some() && connected.next_read().is_none() {
            let wait = refresh.automatic_wait(now);
            connected.plan_read(wait.map(|wait| now + wait));
        }
        false
    }

    /// Whether it is to read them again as the periodic read is due by `now`.
    fn read_due(&mut self, now: Instant) -> bool {
        let Some(connected) = &mut self.connected else {
            return false;
        };
        if connected.next_read().is_none_or(|due| due > now) {
            return false;
        }
        connected.plan_read(None);
        let reads = self.limits.refresh.start_automatic(now);
        self.plan_read(now) || reads
    }

    /// Whether a window reset by `now`. A read is owed for it then, without waiting out
    /// the time between two that tern starts by itself.
    fn window_reset(&mut self, now: Instant) -> bool {
        let limits = &mut self.limits;
        let has_reset = limits.reset.take_if(|reset| reset.due <= now).is_some();
        if has_reset {
            limits.refresh.note_reset();
        }
        has_reset
    }

    /// When the limits are to be looked at next.
    pub(in super::super) fn limits_wake(&self) -> Option<Instant> {
        let read = self.connected.as_ref().and_then(|on| on.next_read());
        let reset = self.limits.reset.as_ref().map(|reset| reset.due);
        read.into_iter().chain(reset).min()
    }
}

impl State {
    pub(in super::super) fn change_limits(&mut self, change: LimitsChange, now: Instant) -> Out {
        let mut out = Out::nothing();
        match change {
            LimitsChange::Refresh => {
                if let Some(server) = self.servers.active_mut()
                    && server.read_asked_limits()
                {
                    out.requests.push(refresh(server.id()));
                }
            }
            LimitsChange::Refreshed { server: id, result } => {
                let Some((key, server)) = self.keyed_mut(id) else {
                    return out;
                };
                let was_asked = server.limits.refresh.finish(now);
                if let Some(connected) = &mut server.connected {
                    connected.plan_read(None);
                }
                if server.plan_read(now) {
                    out.requests.push(refresh(id));
                }
                // Nobody waits for one that tern began by itself.
                if let Err(reason) = result
                    && was_asked
                    && self.servers.is_active(&key)
                {
                    self.on_screen.fail(Some(reason.into()));
                }
            }
            LimitsChange::AskAccess {
                server,
                question,
                subject,
            } => {
                if let Some(server) = self.server_mut(server)
                    && let (Some(connected), Some(config)) =
                        (&mut server.connected, server.config.get())
                    && let Some(ask) = Ask::new(subject, config)
                {
                    *connected.access_mut() = Some(Access { question, ask });
                }
            }
            LimitsChange::Allowed { server, question } => {
                let access = self.server_mut(server).and_then(|server| {
                    let access = server.connected.as_mut()?.access_mut();
                    access.take_if(|access| access.question == question)
                });
                if let Some(Access { question, ask }) = access {
                    let input = Box::new(ask.request());
                    let request = LimitsRequest::Allow { question, input };
                    out.requests.push(Request::Limits { server, request });
                }
            }
        }
        out
    }

    /// Reads the limits of the server on screen as something begins to show them.
    pub(in super::super) fn show_limits(&mut self, now: Instant, out: &mut Out) {
        if let Some(server) = self.servers.active_mut()
            && server.read_shown_limits(now)
        {
            out.requests.push(refresh(server.id()));
        }
    }

    /// Takes in the limits that the providers of a server came with. The Claude accounts
    /// note theirs first, as a window that reset shows empty from then on.
    pub(in super::super) fn limits_came(
        &mut self,
        id: ServerId,
        now: Instant,
        time: Timestamp,
        out: &mut Out,
    ) {
        self.claude_limits_came(id, now, time, out);
        if let Some(server) = self.server_mut(id)
            && server.config().is_some()
            && server.limits_came(now, time)
        {
            out.requests.push(refresh(id));
        }
    }

    /// Reads the limits that are due by `now` as the window wakes, and shows those of a
    /// window that reset as such.
    pub(in super::super) fn wake_limits(
        &mut self,
        id: ServerId,
        now: Instant,
        time: Timestamp,
        out: &mut Out,
    ) {
        let Some(server) = self.server_mut(id) else {
            return;
        };
        // The reset first, so that one read does for both.
        let has_reset = server.window_reset(now);
        if server.read_due(now) {
            out.requests.push(refresh(id));
        }
        if has_reset {
            self.limits_came(id, now, time, out);
        }
    }

    /// Whether the user can still answer `question`.
    pub fn asks_access(&self, server: ServerId, question: AccessId) -> bool {
        let mut servers = self.servers.iter().map(|(_, server)| server);
        let server = servers.find(|followed| followed.id() == server);
        let access = server.and_then(|server| server.connected.as_ref()?.access());
        access.is_some_and(|access| access.question == question)
    }
}

fn refresh(server: ServerId) -> Request {
    let request = LimitsRequest::Refresh;
    Request::Limits { server, request }
}
