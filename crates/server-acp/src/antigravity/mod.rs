//! Antigravity's ACP protocol helpers, ported from upstream's
//! `apps/server/src/provider/acp/AntigravityProtocol.ts` and `AntigravityEditLocation.ts`: what the
//! Antigravity flavor of the ACP adapter (`docs/bridge-to-rust.md`, step 18k) makes of agy's tool
//! calls and session updates. They are pure logic over the types the flavor's hooks take; only the
//! edit preview reads the file an edit changes.
//!
//! - [`edit_location`]: where an edit's snippets land in the file, as a unified diff.

pub mod edit_location;

#[cfg(test)]
mod tests;

pub use edit_location::{
    AntigravityEditPatch, PreEditFileReader, antigravity_edit_patch, is_antigravity_snippet_patch,
    read_antigravity_pre_edit_file,
};
