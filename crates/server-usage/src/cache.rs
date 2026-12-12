//! What the scans keep of each transcript between reads.

use std::path::PathBuf;

use crate::record::Record;
use crate::transcript::{Format, Position};

/// A transcript as the scans know it: its path and how it is read.
pub(crate) type Key = (PathBuf, Format);

/// What a transcript held when it was last read.
#[derive(Debug)]
pub(crate) struct Cached {
    pub size: u64,
    pub mtime_ms: i64,
    pub records: Vec<Record>,
    pub tail_records: Vec<Record>,
    pub malformed: Vec<i64>,
    pub position: Position,
}
