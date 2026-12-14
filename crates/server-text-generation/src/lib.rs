//! tern-server's text generation (step 18e of `docs/bridge-to-rust.md`): thread titles, branch
//! names, commit messages and pull request text.
//!
//! Upstream's prompts, sanitizing and title context are here, and so are its Claude
//! (`claude -p`) and Codex (`codex exec`) runners with their arguments, input, timeouts and
//! output parsing, and a title's linked context (`links`). The provider registry routes each
//! request through [`Router`] and prepares what runs it (`service`).

#![warn(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod context;
mod links;
mod operation;
mod prompts;
mod run;
mod sanitize;
mod service;
mod title;
mod utf16;

pub use context::{format_thread_title_context, is_attachment_only_bootstrap_prompt};
pub use links::{LinkResolver, LinkSubject, thread_title_links};
pub use operation::{Operation, TextGenerationError};
pub use prompts::{Output, Prompt};
pub use sanitize::{feature_branch_name, fold_latin_diacritics, generated_branch_name};
pub use service::{
    Error, PreparedLaunch, Routed, Router, Runner, TextGeneration, extract_json_object,
};
pub use title::TitleOutcome;
