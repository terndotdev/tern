//! tern-server's text generation (step 18e of `docs/bridge-to-rust.md`): thread titles, branch
//! names, commit messages and pull request text.
//!
//! Upstream's prompts, sanitizing and title context are here. Its Claude (`claude -p`) and
//! Codex (`codex exec`) runners follow; until then the bridge runs every request.

mod context;
mod operation;
mod prompts;
mod sanitize;
mod utf16;

pub use context::{format_thread_title_context, is_attachment_only_bootstrap_prompt};
pub use operation::{Operation, TextGenerationError};
pub use prompts::{Output, Prompt};
pub use sanitize::fold_latin_diacritics;
