//! Workflows that people and agents define, beside the ones tern comes with
//! ([`super::templates`]). `docs/workflow-definitions.md` says how to write one.
//!
//! A definition is JSON, checked ([`format::read`]) and compiled to the same kind of [`Template`] as
//! tern's own ([`compiled`]), so one engine carries both out.

pub mod format;

use std::sync::Arc;

use serde_json::Value;

use self::format::Definition;
use super::engine::{Start, Template};

/// What a definition says of its workflow besides the inputs and the plan.
#[derive(Debug, Clone, PartialEq)]
pub struct Defined {
    /// Names its content ([`format::hash`]).
    pub hash: String,
    pub title: Option<String>,
    pub description: Option<String>,
    /// What may start its runs.
    pub starts: Vec<Start>,
    /// When it says a schedule could start it.
    pub schedule: Option<Value>,
}

/// The template that carries the `definition` out, as `version` of `workflow`.
pub fn compiled(workflow: &str, version: u32, definition: Definition) -> Template {
    let (plan, parameters) = (definition.plan, definition.parameters.clone());
    Template {
        workflow: workflow.to_owned(),
        version,
        parameters: definition.parameters,
        plan: Arc::new(move |input| format::given(&plan, &parameters, input)),
        defined: Some(Defined {
            hash: definition.hash,
            title: definition.title,
            description: definition.description,
            starts: definition.starts,
            schedule: definition.schedule,
        }),
    }
}
