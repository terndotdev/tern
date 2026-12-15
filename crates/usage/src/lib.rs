//! The Usage page's logic, GPUI-free: the periods it offers and the window
//! each asks the server for (`period`), whether it measures cost or tokens
//! (`metric`), the providers it shows and the picker that hides them
//! (`providers`), the numbers it draws from an answer (`summary`, `chart`),
//! the agents' limits pooled by provider (`limits`),
//! how it writes them (`format`), which read it takes (`read`), and the
//! servers it reads at once (`servers`) with their answers summed (`merge`).
//! The page is in `tern-usage-view`.

#![warn(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

pub mod chart;
pub mod format;
pub mod limits;
pub mod merge;
pub mod metric;
pub mod model;
pub mod period;
pub mod price_form;
pub mod price_table;
pub mod providers;
pub mod read;
pub mod servers;
pub mod summary;

#[cfg(any(test, feature = "testing", debug_assertions))]
pub mod testing;
