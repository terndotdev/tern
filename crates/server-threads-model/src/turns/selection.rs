//! What a model selection change does to the thread's provider sessions, as
//! `tern-server-threads`' `turns::selection` plans it (`ProviderSwitchService.plan`).

/// `ProviderSessionTransition`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Transition {
    Reuse,
    SwitchModelInSession,
    RestartAndResume,
    CreateWithHandoff,
    Reject(String),
}

/// The transition and the live sessions it releases.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    pub transition: Transition,
    /// Whether the thread had a session or a native provider thread on its instance.
    pub has_current: bool,
    /// Whether the change moves the thread to another provider instance.
    pub instance_changed: bool,
    /// The target instance, when no adapter is registered for it.
    pub missing_adapter: Option<String>,
    pub release: Vec<String>,
    /// The live sessions that can apply a selection to a running turn
    /// (`applyModelSelection`).
    pub applies_in_session: Vec<String>,
}
