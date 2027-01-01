//! Gathers a terminal's output into batches, so a program that prints fast,
//! such as `yes` or a large `cat`, wakes the UI once a frame instead of once
//! a chunk.

use std::time::Duration;

use tern_core::Instant;

/// About one frame at 120Hz: the longest output waits before it is drawn.
pub const INTERVAL: Duration = Duration::from_millis(8);
/// A batch this large goes out at once, which bounds the work of one frame.
pub const LIMIT: usize = 256 * 1024;

/// Output waiting to go to the screen.
#[derive(Debug)]
pub struct OutputBatch {
    pending: String,
    /// When the oldest output waiting arrived.
    since: Option<Instant>,
    interval: Duration,
    limit: usize,
}

impl Default for OutputBatch {
    fn default() -> Self {
        Self::new(INTERVAL, LIMIT)
    }
}

impl OutputBatch {
    pub fn new(interval: Duration, limit: usize) -> Self {
        Self {
            pending: String::new(),
            since: None,
            interval,
            limit,
        }
    }

    /// Adds output that arrived at `now`. Returns the batch when it grew to
    /// its limit or is due, else keeps it for later.
    pub fn push(&mut self, data: &str, now: Instant) -> Option<String> {
        if data.is_empty() {
            return None;
        }
        self.pending.push_str(data);
        let since = *self.since.get_or_insert(now);
        if self.pending.len() >= self.limit || now.duration_since(since) >= self.interval {
            return self.take();
        }
        None
    }

    /// When the output waiting must go out, if any waits.
    pub fn deadline(&self) -> Option<Instant> {
        self.since.map(|since| since + self.interval)
    }

    /// Everything waiting, as one batch, as before an event that is not
    /// output, so the screen sees them in order.
    pub fn take(&mut self) -> Option<String> {
        self.since = None;
        if self.pending.is_empty() {
            return None;
        }
        Some(std::mem::take(&mut self.pending))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_within_a_frame_goes_out_together() {
        let start = Instant::now();
        let mut batch = OutputBatch::new(Duration::from_millis(8), 1024);
        assert_eq!(batch.push("a", start), None);
        assert_eq!(batch.deadline(), Some(start + Duration::from_millis(8)));
        assert_eq!(batch.push("b", start + Duration::from_millis(3)), None);
        // The deadline stays with the oldest output.
        assert_eq!(batch.deadline(), Some(start + Duration::from_millis(8)));
        assert_eq!(
            batch.push("c", start + Duration::from_millis(8)).as_deref(),
            Some("abc")
        );
        assert_eq!(batch.deadline(), None);
        assert_eq!(batch.take(), None);
    }

    #[test]
    fn a_full_batch_goes_out_at_once() {
        let start = Instant::now();
        let mut batch = OutputBatch::new(Duration::from_secs(1), 4);
        assert_eq!(batch.push("ab", start), None);
        assert_eq!(batch.push("cde", start).as_deref(), Some("abcde"));
        assert_eq!(batch.push("f", start), None);
    }

    #[test]
    fn taking_empties_the_batch_for_the_next_event() {
        let start = Instant::now();
        let mut batch = OutputBatch::default();
        assert_eq!(batch.push("", start), None);
        assert_eq!(batch.deadline(), None);
        batch.push("x", start);
        assert_eq!(batch.take().as_deref(), Some("x"));
        assert_eq!(batch.deadline(), None);
        // The next output starts a new frame.
        let later = start + Duration::from_secs(5);
        assert_eq!(batch.push("y", later), None);
        assert_eq!(batch.deadline(), Some(later + INTERVAL));
    }
}
