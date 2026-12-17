//! Thread search's text rules, ported from `packages/shared/src/paletteSearch.ts`: JavaScript's
//! folding and classes of characters (`text`), the query's tokens (`query`), grading a message
//! (`matcher`) and the snippet it shows (`snippet`). `tern-server-projection`'s `search` runs the
//! SQL and ranks with them.

pub mod matcher;
pub mod query;
pub mod snippet;
pub mod text;
