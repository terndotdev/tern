//! What the connect form says and what it is doing, apart from its fields.

/// The connect form. Whoever holds it changes it by a [`Step`].
#[derive(Debug, PartialEq, Eq)]
pub struct Form {
    /// What went wrong, as the form says it.
    error: Option<String>,
    /// Whether a pairing from the form is under way.
    pairing: bool,
    /// Whether the entry of the server on this computer is being saved.
    saving_local: bool,
    /// Whether a saved connection is being removed.
    removing: bool,
    /// Whether the form is open in the dialog that adds a server.
    in_dialog: bool,
}

/// What becomes of the form.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    /// It says what went wrong, or that nothing did.
    Say(Option<String>),
    Pairing(bool),
    SavingLocal(bool),
    Removing(bool),
    InDialog(bool),
}

impl Form {
    /// The form before anything was done with it.
    pub fn new() -> Self {
        Self {
            error: None,
            pairing: false,
            saving_local: false,
            removing: false,
            in_dialog: false,
        }
    }

    pub fn take(&mut self, step: Step) {
        match step {
            Step::Say(error) => self.error = error,
            Step::Pairing(on) => self.pairing = on,
            Step::SavingLocal(on) => self.saving_local = on,
            Step::Removing(on) => self.removing = on,
            Step::InDialog(on) => self.in_dialog = on,
        }
    }

    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    pub fn is_pairing(&self) -> bool {
        self.pairing
    }

    pub fn is_saving_local(&self) -> bool {
        self.saving_local
    }

    pub fn is_in_dialog(&self) -> bool {
        self.in_dialog
    }

    /// Whether it can pair with a server now.
    pub fn can_pair(&self) -> bool {
        !self.pairing && !self.removing
    }

    /// Whether a saved server can be removed now.
    pub fn can_remove(&self) -> bool {
        !self.removing && !self.pairing && !self.saving_local
    }
}

impl Default for Form {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pairing_and_a_removal_keep_each_other_out() {
        let mut form = Form::new();
        assert!(form.can_pair() && form.can_remove());
        // Saving the server on this computer leaves the pairing be.
        for (step, can_pair) in [
            (Step::Pairing as fn(bool) -> Step, false),
            (Step::Removing, false),
            (Step::SavingLocal, true),
        ] {
            form.take(step(true));
            assert_eq!((form.can_pair(), form.can_remove()), (can_pair, false));
            form.take(step(false));
            assert_eq!(form, Form::new());
        }
    }
}
