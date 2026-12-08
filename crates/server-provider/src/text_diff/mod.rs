//! Unified diff text for a file edit, ported from the npm `diff` package (jsdiff) 8.0.3 so the
//! text matches upstream's byte for byte.
//!
//! - `line_diff`: the Myers diff of `diff/base.js` over the line tokens of `diff/line.js`.
//! - `patch`: `structuredPatch` and `formatPatch` with `FILE_HEADERS_ONLY`, from
//!   `patch/create.js`.
//!
//! Only what upstream's ACP adapter uses is ported: no callbacks or timeouts, no other diff kinds,
//! and no patch parsing or applying.

mod line_diff;
mod patch;
#[cfg(test)]
mod tests;

pub use patch::{Hunk, StructuredPatch, format_patch_file_headers_only, structured_patch};
