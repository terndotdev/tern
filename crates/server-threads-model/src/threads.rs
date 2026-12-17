//! Thread decisions: what a command decides (`plan`), what each thread command does to a thread
//! from the state read for it (`decide`, with the records it reads in `work`), what the queue
//! commands decide (`control`), what stopping and interrupting a thread's work decides (`stop`),
//! and the palette visit a thread open records (`opens`).

pub mod control;
pub mod decide;
pub mod opens;
pub mod plan;
pub mod stop;
pub mod work;
