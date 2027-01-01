//! The panel beside the conversation. Each thread has one of its own, and so has the
//! new thread of each project.

use tern_core::Unique;

/// One panel, from when its thread or new thread first has it until that is gone. A new
/// thread keeps it as it becomes a thread, and the project's next one gets another.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Slot(Unique);

impl Slot {
    pub fn fresh() -> Self {
        Self(Unique::fresh())
    }
}
