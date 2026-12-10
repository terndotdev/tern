//! tern-server's text generation (step 18e of `docs/bridge-to-rust.md`): thread titles, branch
//! names, commit messages and pull request text.
//!
//! Upstream's prompts, sanitizing and title context are here, and so are its Claude
//! (`claude -p`) and Codex (`codex exec`) runners with their arguments, input, timeouts and
//! output parsing. The bridge still routes each request (`service`) and answers it for every
//! other provider, until their adapters move; Codex's launch comes from the provider registry.

mod context;
mod operation;
mod prompts;
mod run;
mod sanitize;
mod service;
mod title;
mod utf16;

pub use context::{format_thread_title_context, is_attachment_only_bootstrap_prompt};
pub use operation::{Operation, TextGenerationError};
pub use prompts::{Output, Prompt};
pub use sanitize::{feature_branch_name, fold_latin_diacritics, generated_branch_name};
pub use service::{Bridge, Error, PrepareCodex, PreparedLaunch, TextGeneration, run_answer};
pub use title::TitleOutcome;
