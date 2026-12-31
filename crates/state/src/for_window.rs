use std::time::Instant;

use tern_connections::form::{Form, Step};
use tern_l10n::Locale;

use super::clock::{Clock, Counts};

/// What lasts until the window closes.
pub(super) struct ForWindow {
    /// The language the window shows, to see when the setting changes it.
    locale: Locale,
    /// Whether the window is the one the user works in, where they see for
    /// themselves what notifications would say.
    active: bool,
    clock: Clock,
    /// The connect form, which is there with no server too.
    connect_form: Form,
}

impl ForWindow {
    pub(super) fn new(locale: Locale, active: bool, now: Instant) -> Self {
        Self {
            locale,
            active,
            clock: Clock::new(now),
            connect_form: Form::new(),
        }
    }

    /// Ends what is over by `now`, as the window wakes.
    pub(super) fn pass(&mut self, now: Instant) {
        self.clock.pass(now);
    }

    pub(super) fn speak(&mut self, locale: Locale) {
        self.locale = locale;
    }

    pub(super) fn locale(&self) -> Locale {
        self.locale
    }

    pub(super) fn activate(&mut self, active: bool) {
        self.active = active;
    }

    pub(super) fn active(&self) -> bool {
        self.active
    }

    pub(super) fn count(&mut self, counts: Counts) {
        self.clock.count(counts);
    }

    pub(super) fn step_form(&mut self, step: Step) {
        self.connect_form.take(step);
    }

    pub(super) fn connect_form(&self) -> &Form {
        &self.connect_form
    }

    pub(super) fn clock(&self) -> &Clock {
        &self.clock
    }
}
