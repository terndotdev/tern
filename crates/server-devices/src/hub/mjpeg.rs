//! A multipart viewer paints a frame when the next part begins. Repeat the last complete
//! frame once after a quiet period, keeping views into the forwarded chunks.

use std::collections::VecDeque;
use std::future::Future;
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;

use bytes::Bytes;
use hyper::body::{Body, Frame, Incoming};
use tokio::time::{Sleep, sleep};

const HEADER_END: &[u8] = b"\r\n\r\n";
const MAX_HEADER: usize = 16 * 1024;
const MAX_PART: usize = 16 * 1024 * 1024;
const STILL_DELAY: Duration = Duration::from_millis(100);

#[derive(Default)]
struct Tracker {
    disabled: bool,
    header: Vec<u8>,
    remaining: Option<usize>,
    pieces: Vec<Bytes>,
    still: VecDeque<Bytes>,
}

impl Tracker {
    fn feed(&mut self, mut chunk: Bytes) {
        if self.disabled || chunk.is_empty() {
            return;
        }
        self.still.clear();
        while !chunk.is_empty() {
            if self.remaining.is_none() && !self.read_header(&mut chunk) {
                return;
            }
            let Some(left) = self.remaining.as_mut() else {
                self.disabled = true;
                return;
            };
            let take = (*left).min(chunk.len());
            if take > 0 {
                self.pieces.push(chunk.split_to(take));
                *left -= take;
            }
            if *left == 0 {
                let mut tail = self
                    .pieces
                    .iter()
                    .rev()
                    .flat_map(|piece| piece.iter().rev());
                if tail.next() != Some(&b'\n') || tail.next() != Some(&b'\r') {
                    self.disable();
                    return;
                }
                self.remaining = None;
                if chunk.is_empty() {
                    self.still = std::mem::take(&mut self.pieces).into();
                } else {
                    self.pieces.clear();
                }
            }
        }
    }

    fn read_header(&mut self, chunk: &mut Bytes) -> bool {
        let have = self.header.len();
        let scan = chunk.len().min(MAX_HEADER + HEADER_END.len() - have);
        self.header.extend_from_slice(&chunk[..scan]);
        let marker = self
            .header
            .windows(HEADER_END.len())
            .position(|bytes| bytes == HEADER_END);
        let Some(marker) = marker else {
            if self.header.len() <= MAX_HEADER {
                self.pieces.push(chunk.split_to(scan));
            } else {
                self.disable();
            }
            return false;
        };
        let length = (marker <= MAX_HEADER)
            .then(|| part_length(&self.header[..marker]))
            .flatten();
        let Some(length) = length else {
            self.disable();
            return false;
        };
        let consumed = marker + HEADER_END.len() - have;
        self.pieces.push(chunk.split_to(consumed));
        self.header.clear();
        self.remaining = Some(length + 2);
        true
    }

    fn disable(&mut self) {
        *self = Self {
            disabled: true,
            ..Self::default()
        };
    }
}

fn part_length(header: &[u8]) -> Option<usize> {
    if !header.starts_with(b"--") {
        return None;
    }
    let length: usize = header
        .split(|byte| *byte == b'\n')
        .filter_map(|line| {
            let (name, value) = line.split_at(line.iter().position(|byte| *byte == b':')?);
            name.eq_ignore_ascii_case(b"content-length")
                .then_some(&value[1..])
        })
        .find_map(|value| std::str::from_utf8(value).ok()?.trim().parse().ok())?;
    (length <= MAX_PART).then_some(length)
}

pub(super) struct RepeatStill {
    input: Incoming,
    tracker: Tracker,
    due: Option<Pin<Box<Sleep>>>,
    output: VecDeque<Bytes>,
}

impl RepeatStill {
    pub fn new(input: Incoming) -> Self {
        Self {
            input,
            tracker: Tracker::default(),
            due: None,
            output: VecDeque::new(),
        }
    }
}

impl Body for RepeatStill {
    type Data = Bytes;
    type Error = hyper::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Self::Error>>> {
        if let Some(piece) = self.output.pop_front() {
            return Poll::Ready(Some(Ok(Frame::data(piece))));
        }
        match Pin::new(&mut self.input).poll_frame(cx) {
            Poll::Ready(Some(Ok(frame))) => {
                if let Some(bytes) = frame.data_ref() {
                    self.tracker.feed(bytes.clone());
                    self.due =
                        (!self.tracker.still.is_empty()).then(|| Box::pin(sleep(STILL_DELAY)));
                }
                Poll::Ready(Some(Ok(frame)))
            }
            Poll::Pending
                if self
                    .due
                    .as_mut()
                    .is_some_and(|sleep| sleep.as_mut().poll(cx).is_ready()) =>
            {
                self.due = None;
                self.output = std::mem::take(&mut self.tracker.still);
                Poll::Ready(self.output.pop_front().map(|piece| Ok(Frame::data(piece))))
            }
            other => other,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeats_only_a_complete_last_frame_after_split_headers_and_pixels() {
        let part = b"--frame\r\nContent-Length: 3\r\n\r\nabc\r\n";
        for split in 1..part.len() {
            let mut tracker = Tracker::default();
            tracker.feed(Bytes::copy_from_slice(&part[..split]));
            assert!(tracker.still.is_empty());
            tracker.feed(Bytes::copy_from_slice(&part[split..]));
            assert_eq!(
                tracker.still.iter().flatten().copied().collect::<Vec<_>>(),
                part
            );
        }
        let mut tracker = Tracker::default();
        tracker.feed(Bytes::from([part.as_slice(), &part[..7]].concat()));
        assert!(tracker.still.is_empty());
        tracker.feed(Bytes::copy_from_slice(&part[7..]));
        assert_eq!(
            tracker.still.iter().flatten().copied().collect::<Vec<_>>(),
            part
        );
    }

    #[test]
    fn excessive_and_unknown_framing_pass_through_without_retaining_parts() {
        for header in [
            "--frame\r\nContent-Length: 67108864\r\n\r\n",
            "--frame\r\nContent-Type: image/jpeg\r\n\r\n",
        ] {
            let mut tracker = Tracker::default();
            tracker.feed(Bytes::from_static(header.as_bytes()));
            assert!(tracker.disabled);
            assert!(tracker.pieces.is_empty());
            assert!(tracker.still.is_empty());
        }
    }
}
