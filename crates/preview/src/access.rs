//! Decisions a page cannot make, even through an agent. Only browser tabs
//! use these. The UI thread owns the native callbacks and the browser profile.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::fmt;
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

use crate::host::{HostEvent, HostEvents};
use crate::profiles::Profile;

mod certificates;
pub use certificates::{Certificate, Problem};

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum Permission {
    Location,
    ReadClipboard,
    Camera,
    Microphone,
    CameraAndMicrophone,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Wants {
    Permission(Permission),
    Certificate(Problem),
}

/// Do not use a page title, a path or a display name as an identity.
pub fn origin(url: &str) -> Option<String> {
    let url = url::Url::parse(url).ok()?;
    (matches!(url.scheme(), "https" | "http") && url.has_host())
        .then(|| url.origin().ascii_serialization())
}

// Ordinary profiles keep permissions even between tabs. The last private
// tab or popup retires its decisions before another private session opens.
thread_local! {
    static PROFILES: RefCell<HashMap<Profile, Rc<Decisions>>> = RefCell::default();
}

#[derive(Default)]
pub struct Decisions {
    profile: Profile,
    answers: RefCell<HashMap<(String, Permission), bool>>,
    private: RefCell<std::collections::BTreeMap<String, String>>,
    generation: Cell<u64>,
    retired: Cell<bool>,
}

impl Decisions {
    pub fn for_profile(profile: Profile) -> Rc<Self> {
        PROFILES.with_borrow_mut(|profiles| {
            profiles
                .entry(profile)
                .or_insert_with(|| {
                    Rc::new(Self {
                        profile,
                        ..Self::default()
                    })
                })
                .clone()
        })
    }

    pub fn forget(profile: Profile) {
        if let Some(old) = PROFILES.with_borrow_mut(|profiles| profiles.remove(&profile)) {
            old.retired.set(true);
            old.answers.take();
            old.private.take();
        }
    }

    pub fn active(&self) -> bool {
        !self.retired.get()
    }
}

type Reply = Box<dyn FnOnce(bool)>;

impl Permission {
    fn devices(self) -> &'static [Self] {
        use Permission::*;
        match self {
            Location => &[Location],
            ReadClipboard => &[ReadClipboard],
            Camera => &[Camera],
            Microphone => &[Microphone],
            CameraAndMicrophone => &[Camera, Microphone],
        }
    }

    fn remembered(self, site: &str, decisions: &Decisions) -> Option<bool> {
        let answers = decisions.answers.borrow();
        let mut all = Some(true);
        for &device in self.devices() {
            match answers.get(&(site.to_owned(), device)) {
                Some(false) => return Some(false),
                None => all = None,
                Some(true) => {}
            }
        }
        all
    }
}

/// Only the current document may finish its question. The engine invalidates
/// it synchronously, before a queued click or host event reaches the panel.
pub struct Access {
    decisions: Rc<Decisions>,
    committed: RefCell<Option<String>>,
    waiting: RefCell<Weak<Question>>,
}

impl Default for Access {
    fn default() -> Self {
        Self::new(Profile::Original)
    }
}

impl Access {
    pub fn new(profile: Profile) -> Self {
        Self {
            decisions: Decisions::for_profile(profile),
            committed: RefCell::default(),
            waiting: RefCell::default(),
        }
    }

    /// HTML in messages cannot acquire any tab's decisions.
    pub fn isolated() -> Self {
        Self {
            decisions: Rc::new(Decisions {
                retired: Cell::new(true),
                ..Decisions::default()
            }),
            committed: RefCell::default(),
            waiting: RefCell::default(),
        }
    }

    pub fn leave(&self) {
        self.committed.take();
        let pending = self.waiting.take().upgrade();
        if let Some(question) = pending {
            question.cancel();
        }
    }

    pub fn commit(&self, url: &str) {
        self.leave();
        self.committed.replace(origin(url));
    }

    /// The adapter supplies the requesting origin, never the provisional URL.
    pub fn request(
        &self,
        events: &HostEvents,
        url: &str,
        permission: Permission,
        reply: impl FnOnce(bool) + 'static,
    ) {
        let Some(site) = origin(url) else {
            return reply(false);
        };
        if !self.decisions.active() || self.committed.borrow().as_ref() != Some(&site) {
            return reply(false);
        }
        if let Some(answer) = permission.remembered(&site, &self.decisions) {
            return reply(answer);
        }
        self.ask(events, site, Wants::Permission(permission), None, reply);
    }

    /// Only after the main load failed. The engine must still compare the
    /// actual leaf on the retry. A replacement starts a new question.
    pub fn certificate(
        &self,
        events: &HostEvents,
        url: &str,
        certificate: Certificate,
        reply: impl FnOnce(bool) + 'static,
    ) {
        if !Rc::ptr_eq(&certificate.decisions, &self.decisions) || !certificate.matches(url) {
            return reply(false);
        }
        self.ask(
            events,
            certificate.host.clone(),
            Wants::Certificate(certificate.problem),
            Some(certificate),
            reply,
        );
    }

    fn ask(
        &self,
        events: &HostEvents,
        site: String,
        wants: Wants,
        certificate: Option<Certificate>,
        reply: impl FnOnce(bool) + 'static,
    ) {
        if self.waiting.borrow().upgrade().is_some_and(|q| q.pending()) {
            return reply(false);
        }
        let question = Rc::new(Question {
            site,
            wants,
            certificate,
            decisions: self.decisions.clone(),
            deadline: Instant::now() + TIMEOUT,
            reply: RefCell::new(Some(Box::new(reply))),
        });
        self.waiting.replace(Rc::downgrade(&question));
        let _ = events.send(HostEvent::Question(question));
    }
}

impl Drop for Access {
    fn drop(&mut self) {
        self.leave();
    }
}

pub const TIMEOUT: Duration = Duration::from_secs(60);

pub struct Question {
    pub site: String,
    pub wants: Wants,
    certificate: Option<Certificate>,
    decisions: Rc<Decisions>,
    deadline: Instant,
    reply: RefCell<Option<Reply>>,
}

impl Question {
    pub fn pending(&self) -> bool {
        self.reply.borrow().is_some()
            && Instant::now() < self.deadline
            && self.decisions.active()
            && self.certificate.as_ref().is_none_or(Certificate::current)
    }

    /// Navigation, timeout and dismissal are not a remembered “no”.
    pub fn cancel(&self) {
        let reply = self.reply.take();
        if let Some(reply) = reply {
            reply(false);
        }
    }

    fn answer(&self, allow: bool) -> std::io::Result<()> {
        if !self.pending() {
            self.cancel();
            return Ok(());
        }
        let Some(reply) = self.reply.take() else {
            return Ok(());
        };
        if let Some(certificate) = &self.certificate
            && allow
            && let Err(error) = certificate.save()
        {
            reply(false);
            return Err(error);
        }
        if let Wants::Permission(permission) = self.wants {
            // Another tab may have answered first. A stale click cannot
            // override that decision or grant more than the person chose.
            if permission.remembered(&self.site, &self.decisions) == Some(false) {
                reply(false);
            } else {
                {
                    let mut answers = self.decisions.answers.borrow_mut();
                    for &device in permission.devices() {
                        answers.entry((self.site.clone(), device)).or_insert(allow);
                    }
                }
                reply(allow);
            }
        } else {
            reply(allow);
        }
        Ok(())
    }
}

impl Drop for Question {
    fn drop(&mut self) {
        self.cancel();
    }
}

impl PartialEq for Question {
    fn eq(&self, other: &Self) -> bool {
        std::ptr::eq(self, other)
    }
}

impl fmt::Debug for Question {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Question")
            .field("wants", &self.wants)
            .finish_non_exhaustive()
    }
}

#[derive(Default)]
pub(crate) struct Pending(Option<Rc<Question>>);

impl Pending {
    pub fn get(&self) -> Option<&Rc<Question>> {
        self.0.as_ref().filter(|q| q.pending())
    }

    pub fn clear(&mut self) {
        if let Some(question) = self.0.take() {
            question.cancel();
        }
    }

    pub fn show(&mut self, question: Rc<Question>) {
        if !question.pending() || self.get().is_some() {
            question.cancel();
            return;
        }
        self.clear();
        self.0 = Some(question);
    }

    pub fn answer(&mut self, drawn: &Question, allow: bool) -> std::io::Result<bool> {
        if self.get().is_some_and(|q| q.as_ref() == drawn) {
            self.0.take();
            drawn.answer(allow)?;
            return Ok(true);
        }
        Ok(false)
    }
}

impl Drop for Pending {
    fn drop(&mut self) {
        self.clear();
    }
}

#[cfg(test)]
mod tests;
