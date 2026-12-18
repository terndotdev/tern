//! Thread search's rules, ported from `packages/shared/src/paletteSearch.ts` and
//! `orchestration-v2/ThreadSearch.ts`: JavaScript's folding and classes of characters (`text`),
//! the query's tokens (`query`), grading a message (`matcher`), the snippet it shows (`snippet`),
//! one hit per thread ranked with the user's picks and use (`rank`), and the agent's thread
//! search over titles, branches, pull requests and projects (`threads`).
//! `tern-server-projection`'s `search` runs the SQL and hands the rows to them.

pub mod matcher;
pub mod query;
pub mod rank;
pub mod snippet;
pub mod text;
pub mod threads;
