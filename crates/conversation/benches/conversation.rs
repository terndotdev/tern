//! Times what the client does with a thread's conversation: following a
//! server's events ([`Thread::apply`]), recorded ones and a turn that streams
//! into a long history, reading text out of Markdown answers, and finding text
//! in every message.
//!
//! It prints one JSON document in the format of `docs/performance.md`, and
//! nothing when a thread, a text or a match is not what it should be.
//!
//! usage: cargo bench --locked -p tern-conversation --bench conversation
//!        scripts/benchmark.py tern-conversation/conversation    a table, and what it ran on

use std::borrow::Cow;
use std::hint::black_box;
use std::process::ExitCode;
use std::time::Instant;

use harness::{Benchmark, Measured, Workload, expect};
use history::{EVENTS_ANSWERED, EVENTS_UNTIL_STEERED, LiveTurn, Template};
use recording::Recording;
use tern_conversation::find::{
    Occurrence, Place, Segment, entry_source, find_in, markdown_segments, plain_segments,
};
use tern_conversation::markdown::{MarkdownImage, answer_images, composed_link_labels, plain_text};
use tern_conversation::timeline::Entry;
use tern_conversation::{Author, Thread};
use tern_protocol::thread::{ThreadProjection, ThreadStreamItem};
use text::{QUERIES, Query};

#[path = "../../protocol/benches/support/harness.rs"]
mod harness;
#[path = "support/history.rs"]
mod history;
#[path = "../../protocol/benches/support/recording.rs"]
mod recording;
#[path = "support/text.rs"]
mod text;

const BENCHMARK: Benchmark = Benchmark {
    name: "tern-conversation/conversation",
    version: 1,
    source: "crates/conversation/benches/conversation.rs and its support folder",
};

const RECORDED_ITEMS: usize = 75;
/// The snapshots the server sent after the first one, which repeat what the
/// events before them say.
const LATER_SNAPSHOTS: usize = 2;

/// How many answers a pass over Markdown reads.
const ANSWERS: usize = 50;

fn main() -> ExitCode {
    BENCHMARK.run(|| {
        let recording = Recording::read("thread-stream")?;
        let mut items = Vec::new();
        recording.decode(|item| {
            items.push(serde_json::from_value(item)?);
            Ok(())
        })?;
        expect("the items of the recording", RECORDED_ITEMS, items.len())?;
        let (last, sequence) = last_snapshot(&items)?;
        let template = Template::new(last)?;

        let mut workloads = vec![
            recorded(&recording, &items, last)?,
            decoded(&recording, last, sequence)?,
        ];
        for (messages, passes) in [(100, 100), (1_000, 4)] {
            workloads.push(streamed(&recording, &template, messages, passes)?);
        }
        workloads.extend(markdown()?);
        for (messages, passes) in [(100, 4), (1_000, 1)] {
            workloads.extend(find(&template.thread(messages / 2), messages, passes)?);
        }
        Ok(workloads)
    })
}

/// The thread as the server last sent it, and the change it is current to.
fn last_snapshot(items: &[ThreadStreamItem]) -> Result<(&ThreadProjection, u64), String> {
    items
        .iter()
        .rev()
        .find_map(|item| match item {
            ThreadStreamItem::Snapshot {
                snapshot_sequence,
                projection,
                ..
            } => Some((&**projection, *snapshot_sequence)),
            _ => None,
        })
        .ok_or_else(|| "the recording has no snapshot".to_owned())
}

/// The recorded events, decoded before. Without the later snapshots, so the
/// events alone have to lead to what the last one says.
fn recorded(
    recording: &Recording,
    items: &[ThreadStreamItem],
    last: &ThreadProjection,
) -> Result<Measured, String> {
    let mut snapshots = 0;
    let mut events = items.to_vec();
    events.retain(|item| {
        let is_snapshot = matches!(item, ThreadStreamItem::Snapshot { .. });
        snapshots += usize::from(is_snapshot);
        !is_snapshot || snapshots == 1
    });
    expect(
        "the items besides the later snapshots",
        RECORDED_ITEMS - LATER_SNAPSHOTS,
        events.len(),
    )?;
    Workload {
        id: "thread-stream/apply".to_owned(),
        version: 1,
        fixture: Some(recording.path.clone()),
        counts: vec![("items", events.len())],
        passes: 500,
    }
    .measure(|| {
        let events = events.clone();
        let mut thread = Thread::default();
        let start = Instant::now();
        for item in events {
            black_box(thread.apply(black_box(item)));
        }
        let elapsed = start.elapsed();
        ends_as_recorded(&thread, last)?;
        Ok(elapsed)
    })
}

/// Everything recorded, from the text of its frames, as it arrives.
fn decoded(
    recording: &Recording,
    last: &ThreadProjection,
    sequence: u64,
) -> Result<Measured, String> {
    Workload {
        id: "thread-stream/decode-and-apply".to_owned(),
        version: 1,
        fixture: Some(recording.path.clone()),
        counts: vec![
            ("frames", recording.frames()),
            ("bytes", recording.bytes()),
            ("items", RECORDED_ITEMS),
        ],
        passes: 10,
    }
    .measure(|| {
        let mut thread = Thread::default();
        let start = Instant::now();
        black_box(recording).decode(|item| {
            black_box(thread.apply(serde_json::from_value(item)?));
            Ok(())
        })?;
        let elapsed = start.elapsed();
        ends_as_recorded(&thread, last)?;
        expect("the thread's sequence", sequence, thread.sequence)?;
        Ok(elapsed)
    })
}

fn ends_as_recorded(thread: &Thread, last: &ThreadProjection) -> Result<(), String> {
    expect("being synchronized", true, thread.synchronized)?;
    if thread.projection.as_ref() != Some(last) {
        return Err("the thread is not the one in the recording's last snapshot".to_owned());
    }
    Ok(())
}

/// One more turn that streams into a conversation of `messages` messages, all of
/// them made from rows of the recording. It hides rows in both ways an event
/// does: the turn before it is rolled back, and it is steered itself.
fn streamed(
    recording: &Recording,
    template: &Template,
    messages: usize,
    passes: u32,
) -> Result<Measured, String> {
    let turns = messages / 2;
    let before = template.thread(turns);
    let LiveTurn {
        until_steered,
        answered,
        after,
    } = template.live_turn(turns, before.sequence);
    expect(
        "the events of a turn",
        (EVENTS_UNTIL_STEERED, EVENTS_ANSWERED),
        (until_steered.len(), answered.len()),
    )?;
    let events = until_steered.len() + answered.len();
    let once_steered = after.visible_turn_items.split_last().map(|(_, rows)| rows);
    Workload {
        id: format!("messages-{messages}/stream-a-turn"),
        version: 1,
        fixture: Some(recording.path.clone()),
        counts: vec![("messages", messages), ("items", events)],
        passes,
    }
    .measure(|| {
        let mut thread = before.clone();
        let (until_steered, answered) = (until_steered.clone(), answered.clone());
        let mut applied = 0;
        let start = Instant::now();
        for item in until_steered {
            applied += usize::from(thread.apply(black_box(item)));
        }
        let mut elapsed = start.elapsed();
        // An event hides what it has to at once. Each later one that hides rows
        // would make up for one that did not, so the end does not tell.
        let rows = thread
            .projection
            .as_ref()
            .map(|now| &now.visible_turn_items[..]);
        if rows != once_steered {
            return Err("the rows after the steer are not the ones to show".to_owned());
        }
        let start = Instant::now();
        for item in answered {
            applied += usize::from(thread.apply(black_box(item)));
        }
        elapsed += start.elapsed();
        expect("the events that took", events, black_box(applied))?;
        let last = before.sequence + events as u64;
        expect("the thread's sequence", last, thread.sequence)?;
        if thread.projection.as_ref() != Some(&after) {
            return Err("the thread is not the one the turn has to leave".to_owned());
        }
        Ok(elapsed)
    })
}

/// The three texts read out of an answer's Markdown, each by itself.
fn markdown() -> Result<[Measured; 4], String> {
    let answers: Vec<String> = (0..ANSWERS).map(text::answer).collect();
    let (decomposed, shown): (Vec<String>, Vec<String>) =
        (0..ANSWERS).map(text::decomposed_answer).unzip();
    let plain: Vec<String> = (0..ANSWERS).map(text::plain_answer).collect();
    let images = answers.iter().enumerate().map(|(index, answer)| {
        let (src, alt) = text::image(index);
        let offset = answer.find("![").unwrap_or_default();
        vec![MarkdownImage { src, alt, offset }]
    });
    let images: Vec<Vec<MarkdownImage>> = images.collect();
    let as_written: Vec<Option<&str>> = answers.iter().map(|text| Some(&text[..])).collect();
    Ok([
        read_answers("plain-text", 2, &answers, plain_text, &plain)?,
        read_answers("answer-images", 2, &answers, answer_images, &images)?,
        // Nothing to compose, which most answers are: it only looks.
        read_answers(
            "link-labels/composed",
            400,
            &answers,
            |answer| match composed_link_labels(answer) {
                Cow::Borrowed(text) => Some(text),
                Cow::Owned(_) => None,
            },
            &as_written,
        )?,
        read_answers(
            "link-labels/decomposed",
            2,
            &decomposed,
            |answer| composed_link_labels(answer).into_owned(),
            &shown,
        )?,
    ])
}

/// Times `read` on every answer, which has to give what is `expected` of each.
fn read_answers<'a, T: PartialEq>(
    part: &str,
    passes: u32,
    answers: &'a [String],
    read: impl Fn(&'a str) -> T,
    expected: &[T],
) -> Result<Measured, String> {
    Workload {
        id: format!("markdown/{part}"),
        version: 1,
        fixture: None,
        counts: vec![
            ("answers", answers.len()),
            ("bytes", answers.iter().map(String::len).sum()),
        ],
        passes,
    }
    .measure(|| {
        let mut found = Vec::with_capacity(answers.len());
        let start = Instant::now();
        for answer in answers {
            found.push(black_box(read(black_box(answer))));
        }
        let elapsed = start.elapsed();
        expect("the answers read", expected.len(), found.len())?;
        match found.iter().zip(expected).position(|(a, b)| a != b) {
            Some(index) => Err(format!("answer {index} was not read as it should be")),
            None => Ok(elapsed),
        }
    })
}

/// A message find searches, with its text read into segments.
struct Row<'a> {
    author: Author,
    source: &'a str,
    segments: Vec<Segment>,
}

/// Reading `messages` messages into what find searches, then searching them for
/// every query in turn, as when the user types one after the other.
fn find(thread: &Thread, messages: usize, passes: u32) -> Result<[Measured; 2], String> {
    let timeline = thread.timeline();
    let sources: Vec<(Author, &str)> = timeline
        .iter()
        .filter_map(|entry| {
            let Entry::Message(message) = entry else {
                return None;
            };
            Some((message.author, entry_source(entry)?.1))
        })
        .collect();
    expect("the messages", messages, sources.len())?;
    let bytes = sources.iter().map(|(_, source)| source.len()).sum();
    let segments: Vec<Vec<String>> = (0..messages / 2)
        .flat_map(|turn| [text::question_segments(turn), text::answer_segments(turn)])
        .collect();

    let prepared = Workload {
        id: format!("find-{messages}/segments"),
        version: 1,
        fixture: None,
        counts: vec![("messages", messages), ("bytes", bytes)],
        passes,
    }
    .measure(|| {
        let start = Instant::now();
        let rows = read_rows(black_box(&sources));
        let elapsed = start.elapsed();
        for (row, expected) in rows.iter().zip(&segments) {
            let found: Vec<&str> = row.segments.iter().map(Segment::text).collect();
            if found != *expected {
                return Err(format!("expected the segments {expected:?}, got {found:?}"));
            }
        }
        Ok(elapsed)
    })?;

    let rows = read_rows(&sources);
    let searched = Workload {
        id: format!("find-{messages}/search"),
        version: 1,
        fixture: None,
        counts: vec![
            ("messages", messages),
            ("bytes", bytes),
            ("queries", QUERIES.len()),
        ],
        passes,
    }
    .measure(|| {
        let mut found: Vec<Vec<Vec<Occurrence>>> = Vec::with_capacity(QUERIES.len());
        let start = Instant::now();
        for query in &QUERIES {
            let text = black_box(query.text);
            found.push(
                rows.iter()
                    .map(|row| find_in(&row.segments, text))
                    .collect(),
            );
        }
        let elapsed = start.elapsed();
        for (query, found) in QUERIES.iter().zip(&found) {
            for (row, found) in rows.iter().zip(found) {
                check(query, row, found)?;
            }
        }
        Ok(elapsed)
    })?;
    Ok([prepared, searched])
}

/// Reads each message as the view does: a question as typed, an answer as
/// Markdown whose code blocks are drawn on their own.
fn read_rows<'a>(sources: &[(Author, &'a str)]) -> Vec<Row<'a>> {
    sources
        .iter()
        .map(|&(author, source)| Row {
            author,
            source,
            segments: match author {
                Author::User => plain_segments(source),
                Author::Assistant => markdown_segments(source, true),
            },
        })
        .collect()
}

/// Whether the query was found as often as the message holds it, and in exactly
/// the places of its source that say it, in order.
fn check(query: &Query, row: &Row, found: &[Occurrence]) -> Result<(), String> {
    let expected = match row.author {
        Author::User => (query.in_question, 0),
        Author::Assistant => (query.in_answer, query.in_code),
    };
    let in_code = found.iter().filter(|at| Query::is_code(at.place)).count();
    expect(
        format!("{:?} outside code and in it", query.text),
        expected,
        (found.len() - in_code, in_code),
    )?;
    // No text here changes its length in lowercase, and none has a query in its
    // markup, so a search of the lowercase source finds the same ranges.
    let (source, wanted) = (row.source.to_lowercase(), query.text.to_lowercase());
    // An answer's code block comes after all the text a query is in.
    let code = source.find("```");
    let said = source.match_indices(&wanted).map(|(at, text)| Occurrence {
        place: match code {
            Some(start) if at > start => Place::Code(start),
            _ => Place::Text,
        },
        range: at..at + text.len(),
    });
    expect(
        format!("the places of {:?}", query.text),
        &said.collect::<Vec<_>>()[..],
        found,
    )
}
