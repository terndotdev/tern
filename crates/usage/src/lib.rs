//! The Usage page's logic, GPUI-free: the periods it offers and the window
//! each asks the server for (`period`), the providers it shows and the
//! picker that hides them (`providers`), the numbers it draws from an answer
//! (`summary`, `chart`), how it writes them (`format`) and which read it
//! takes (`read`). The page is in `tern-usage-view`.

pub mod chart;
pub mod format;
pub mod period;
pub mod providers;
pub mod read;
pub mod summary;

#[cfg(any(test, feature = "testing", debug_assertions))]
pub mod testing;
