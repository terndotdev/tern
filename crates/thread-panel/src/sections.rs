//! The sections of the thread panel, as upstream's `threadDetailsItems.ts`
//! lists its items: which show and which the user folded.

/// A section of the thread panel, in the panel's order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Section {
    /// The machine the thread runs on and its folder.
    Workspace,
    /// CPU and memory of the thread's processes.
    Resources,
    /// The branch, its pull request, the changes and the Git actions.
    Git,
    /// The scheduled tasks that run in the thread.
    Automations,
    /// The workflow run the thread is a step of.
    Workflows,
    /// The agents that ran the thread before the one that runs it now.
    Agents,
    /// The agent's task list.
    Tasks,
    /// The providers' usage limits.
    Limits,
    /// How full the model's context is.
    Context,
}

impl Section {
    pub const ALL: [Section; 9] = [
        Section::Workspace,
        Section::Resources,
        Section::Git,
        Section::Automations,
        Section::Workflows,
        Section::Agents,
        Section::Tasks,
        Section::Limits,
        Section::Context,
    ];

    /// The key the section is kept under. Never rename one.
    pub fn key(self) -> &'static str {
        match self {
            Section::Workspace => "workspace",
            Section::Resources => "resources",
            Section::Git => "git",
            Section::Automations => "automations",
            Section::Workflows => "workflows",
            Section::Agents => "agents",
            Section::Tasks => "tasks",
            Section::Limits => "limits",
            Section::Context => "context",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|section| section.key() == key)
    }

    /// Whether the section shows before the user chooses. The thread panel
    /// is the only place to see usage limits and context usage.
    fn shown_at_first(self) -> bool {
        self != Section::Tasks
    }
}

/// What the user chooses about the sections.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Choice {
    /// To show this one or to hide it.
    Visible(Section, bool),
    /// To fold it to its heading, or to open it again.
    Folded(Section, bool),
    /// To show the default ones again.
    Reset,
}

/// Which sections the user showed or hid, and which they folded. Only
/// choices that differ from a section's default are kept, so a later
/// default reaches everyone who never chose.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SectionChoices {
    shown: Vec<Section>,
    hidden: Vec<Section>,
    folded: Vec<Section>,
}

impl SectionChoices {
    /// The choices kept as these lists of keys. Unknown keys are left out,
    /// and a section in both of the first two is hidden.
    pub fn from_keys<'a>(
        shown: impl IntoIterator<Item = &'a str>,
        hidden: impl IntoIterator<Item = &'a str>,
        folded: impl IntoIterator<Item = &'a str>,
    ) -> Self {
        let mut choices = Self::default();
        for section in shown.into_iter().filter_map(Section::from_key) {
            choices.set_visible(section, true);
        }
        for section in hidden.into_iter().filter_map(Section::from_key) {
            choices.set_visible(section, false);
        }
        for section in folded.into_iter().filter_map(Section::from_key) {
            choices.set_folded(section, true);
        }
        choices
    }

    pub fn shown(&self) -> impl Iterator<Item = &'static str> + '_ {
        self.shown.iter().map(|section| section.key())
    }

    pub fn hidden(&self) -> impl Iterator<Item = &'static str> + '_ {
        self.hidden.iter().map(|section| section.key())
    }

    pub fn folded(&self) -> impl Iterator<Item = &'static str> + '_ {
        self.folded.iter().map(|section| section.key())
    }

    pub fn is_visible(&self, section: Section) -> bool {
        if self.hidden.contains(&section) {
            return false;
        }
        self.shown.contains(&section) || section.shown_at_first()
    }

    pub fn is_folded(&self, section: Section) -> bool {
        self.folded.contains(&section)
    }

    pub fn choose(&mut self, choice: Choice) {
        match choice {
            Choice::Visible(section, visible) => self.set_visible(section, visible),
            Choice::Folded(section, folded) => self.set_folded(section, folded),
            Choice::Reset => self.reset_visible(),
        }
    }

    /// Shows or hides `section`, keeping the choice only where it differs
    /// from the default.
    pub fn set_visible(&mut self, section: Section, visible: bool) {
        self.shown.retain(|shown| *shown != section);
        self.hidden.retain(|hidden| *hidden != section);
        if visible != section.shown_at_first() {
            let list = if visible {
                &mut self.shown
            } else {
                &mut self.hidden
            };
            list.push(section);
        }
    }

    pub fn set_folded(&mut self, section: Section, folded: bool) {
        self.folded.retain(|kept| *kept != section);
        if folded {
            self.folded.push(section);
        }
    }

    /// Whether every section shows as it does before the user chooses.
    pub fn is_default(&self) -> bool {
        self.shown.is_empty() && self.hidden.is_empty()
    }

    /// Back to the default sections, keeping what the user folded.
    pub fn reset_visible(&mut self) {
        self.shown.clear();
        self.hidden.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_tasks_wait_to_be_asked_for() {
        let choices = SectionChoices::default();
        let shown: Vec<Section> = Section::ALL
            .into_iter()
            .filter(|section| choices.is_visible(*section))
            .collect();
        assert_eq!(
            shown,
            [
                Section::Workspace,
                Section::Resources,
                Section::Git,
                Section::Automations,
                Section::Workflows,
                Section::Agents,
                Section::Limits,
                Section::Context,
            ]
        );
    }

    #[test]
    fn only_choices_away_from_the_default_are_kept() {
        let mut choices = SectionChoices::default();
        choices.set_visible(Section::Tasks, true);
        choices.set_visible(Section::Context, false);
        assert!(choices.is_visible(Section::Tasks) && !choices.is_visible(Section::Context));
        assert!(!choices.is_default());
        choices.set_visible(Section::Tasks, false);
        choices.set_visible(Section::Context, true);
        assert!(choices.is_default());
        assert_eq!(choices, SectionChoices::default());
    }

    #[test]
    fn kept_keys_read_back_and_unknown_ones_are_dropped() {
        let choices =
            SectionChoices::from_keys(["tasks", "servers"], ["context"], ["git", "context"]);
        assert!(choices.is_visible(Section::Tasks));
        assert!(!choices.is_visible(Section::Context));
        assert!(choices.is_folded(Section::Git));
        assert!(choices.is_folded(Section::Context));
        let again = SectionChoices::from_keys(choices.shown(), choices.hidden(), choices.folded());
        assert_eq!(again, choices);
    }

    #[test]
    fn going_back_to_the_default_keeps_the_folds() {
        let mut choices = SectionChoices::from_keys(["context"], ["agents"], ["limits"]);
        choices.reset_visible();
        assert!(choices.is_default());
        assert!(choices.is_folded(Section::Limits));
    }
}
