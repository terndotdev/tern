//! The rail beside the conversation: a short tick per prompt of the user's,
//! with the one of the turn being read lit, that takes the reader to it.
//!
//! Ported from the timeline minimap of
//! `upstream/apps/web/src/components/chat/MessagesTimeline.logic.ts`
//! (`resolveTimelineMinimapHeightStyle`, `resolveTimelineMinimapMarkCount`,
//! `resolveTimelineMinimapMarkIndex`). Upstream lights every turn on
//! screen; tern lights only the one being read, so the rail shows where the
//! reader is rather than a count that grows and shrinks with the answers'
//! lengths.

/// How far apart ticks sit while the rail has room.
pub const SPACING: f32 = 8.;
/// Ticks closer than this merge into one, which then stands for its
/// neighbours too.
pub const MIN_SPACING: f32 = 5.;
/// The fewest turns that show a rail.
pub const MIN_TURNS: usize = 2;
/// The room the rail leaves above and below it in the conversation area.
const MARGIN: f32 = 236.;
/// The rail is never shorter than this, even in a short area.
const MIN_HEIGHT: f32 = 64.;
/// The room the list leaves on each side of the column without a rail.
pub const GUTTER: f32 = 12.;
/// The room between the column's edge and the rail.
pub const GAP: f32 = 10.;
/// The rail's width, as wide as upstream's longest strip.
pub const WIDTH: f32 = 24.;

/// Whether a thread of `turns` prompts has a rail.
pub fn shows(turns: usize) -> bool {
    turns >= MIN_TURNS
}

/// The room on each side of the column: the rail and the gap before it.
/// Every thread keeps it, with a rail or without one, so the column and the
/// composer keep their width and place from thread to thread and as a
/// thread gets its second prompt. Both sides keep the same room, so the
/// column stays centered.
pub const SIDE_ROOM: f32 = GAP + WIDTH;
/// How much further in than the list's gutter the column and the composer
/// sit on each side, to leave the rail its room.
pub const LANE_INSET: f32 = SIDE_ROOM - GUTTER;

/// The rail as drawn.
#[derive(Debug, Clone, PartialEq)]
pub struct Rail {
    /// From the first tick's center to the last one's.
    pub height: f32,
    pub ticks: Vec<Tick>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Tick {
    /// Where its center sits, from the rail's top.
    pub top: f32,
    /// The first turn it stands for, counted from the first prompt loaded,
    /// which a click goes to.
    pub turn: usize,
    /// Whether it stands for the turn being read.
    pub lit: bool,
}

/// The rail for the prompts loaded, which start at `turn_rows`, rows of the
/// conversation in order, in an area `area` high, with `reading` the row the
/// reader is at. Prompts in pages not loaded yet have no tick: the rail spans
/// what the list can scroll through, as a scrollbar does, and grows as older
/// pages load. `None` with fewer than two prompts.
pub fn rail(turn_rows: &[usize], reading: Option<usize>, area: f32) -> Option<Rail> {
    let turns = turn_rows.len();
    if !shows(turns) {
        return None;
    }
    let height = height(turns, area);
    let count = tick_count(turns, height);
    let read = reading.map(|row| turn_at(row, turn_rows));
    let mut ticks: Vec<Tick> = (0..count)
        .map(|index| Tick {
            top: index as f32 / (count - 1) as f32 * height,
            turn: usize::MAX,
            lit: false,
        })
        .collect();
    for turn in 0..turns {
        let tick = &mut ticks[tick_of(turn, turns, count)];
        tick.turn = tick.turn.min(turn);
        tick.lit |= read == Some(turn);
    }
    // A tick no turn rounds to has nothing to stand for.
    ticks.retain(|tick| tick.turn != usize::MAX);
    Some(Rail { height, ticks })
}

/// How tall the rail is: ticks [`SPACING`] apart, but no taller than the
/// area leaves room for.
pub fn height(turns: usize, area: f32) -> f32 {
    let natural = (turns.saturating_sub(1) as f32 * SPACING).max(1.);
    natural.min((area - MARGIN).max(MIN_HEIGHT))
}

/// How many ticks fit `height`, as upstream's
/// `resolveTimelineMinimapMarkCount`. Past that, neighbouring turns share one.
pub fn tick_count(turns: usize, height: f32) -> usize {
    if height <= 0. {
        return turns;
    }
    let capacity = (height / MIN_SPACING).floor() as usize + 1;
    turns.min(capacity.max(2))
}

/// The tick nearest `turn`'s own place on the rail.
pub fn tick_of(turn: usize, turns: usize, ticks: usize) -> usize {
    if ticks >= turns {
        return turn;
    }
    ((turn as f32 / (turns - 1) as f32) * (ticks - 1) as f32).round() as usize
}

/// The turn `row` belongs to, a turn running from its prompt's row up to
/// the next prompt's. A row before the first prompt, the end of an answer
/// whose prompt is in a page not loaded yet, goes with the first turn.
pub fn turn_at(row: usize, turn_rows: &[usize]) -> usize {
    turn_rows
        .partition_point(|&start| start <= row)
        .saturating_sub(1)
}

/// The first line of a prompt, for the preview beside its tick.
pub fn preview(text: &str) -> &str {
    text.lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or_default()
}

/// An answer as plain text on one line, for the preview beside a tick:
/// without the marks Markdown draws with, such as headings, emphasis, code
/// ticks and link targets.
pub fn plain(markdown: &str) -> String {
    let lines = markdown.lines().map(|line| {
        let line = line.trim_start();
        let line = line.trim_start_matches('#').trim_start();
        line.strip_prefix("- ")
            .or_else(|| line.strip_prefix("* "))
            .unwrap_or(line)
    });
    let text = lines.collect::<Vec<_>>().join(" ");
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '`' | '*' => {}
            // A link keeps its text and drops where it goes.
            ']' if chars.peek() == Some(&'(') => {
                for c in chars.by_ref() {
                    if c == ')' {
                        break;
                    }
                }
            }
            '[' => {}
            c => out.push(c),
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_short_thread_shows_no_rail() {
        assert_eq!(rail(&[0], Some(2), 600.), None);
        assert_eq!(rail(&[], None, 600.), None);
    }

    #[test]
    fn ticks_sit_evenly_apart_while_they_fit() {
        let rail = rail(&[0, 4, 9, 12], None, 600.).unwrap();
        assert_eq!(rail.height, 24.);
        let tops: Vec<f32> = rail.ticks.iter().map(|tick| tick.top).collect();
        assert_eq!(tops, [0., 8., 16., 24.]);
        let turns: Vec<usize> = rail.ticks.iter().map(|tick| tick.turn).collect();
        assert_eq!(turns, [0, 1, 2, 3]);
    }

    #[test]
    fn many_turns_squeeze_the_rail_then_share_ticks() {
        // 60 turns would want 472px; a 400px area leaves 164px.
        let rows: Vec<usize> = (0..60).map(|turn| turn * 3).collect();
        let rail = rail(&rows, None, 400.).unwrap();
        assert_eq!(rail.height, 164.);
        // At least 5px apart: 33 ticks, the last at the bottom.
        assert_eq!(rail.ticks.len(), 33);
        assert_eq!(rail.ticks.last().unwrap().top, 164.);
        assert_eq!(rail.ticks.last().unwrap().turn, 59);
        assert!(
            rail.ticks
                .windows(2)
                .all(|pair| pair[1].top - pair[0].top >= MIN_SPACING)
        );
        // The rail never gets shorter than its least.
        assert_eq!(height(60, 100.), 64.);
    }

    #[test]
    fn an_older_page_loaded_adds_ticks_above() {
        // Two prompts loaded, then the page before them with four more.
        let recent = rail(&[0, 3], Some(4), 600.).unwrap();
        let all = rail(&[0, 3, 6, 9, 12, 15], Some(16), 600.).unwrap();
        assert_eq!(recent.ticks.len(), 2);
        assert_eq!(all.ticks.len(), 6);
        assert!(all.height > recent.height);
        // The reader stays in the same turn, the last.
        assert!(recent.ticks.last().unwrap().lit);
        assert!(all.ticks.last().unwrap().lit);
    }

    #[test]
    fn only_the_turn_being_read_lights() {
        // Turns start at rows 0, 5, 10 and 20; the reader is at row 7, in the
        // answer of the second, while the third shows below it.
        let rail = rail(&[0, 5, 10, 20], Some(7), 600.).unwrap();
        let lit: Vec<bool> = rail.ticks.iter().map(|tick| tick.lit).collect();
        assert_eq!(lit, [false, true, false, false]);
        // Nothing lights while the row read is not known.
        let rail = super::rail(&[0, 5, 10, 20], None, 600.).unwrap();
        assert!(rail.ticks.iter().all(|tick| !tick.lit));
    }

    #[test]
    fn a_row_belongs_to_the_turn_of_the_prompt_above_it() {
        let rows = [2, 5, 10];
        assert_eq!(turn_at(5, &rows), 1);
        assert_eq!(turn_at(9, &rows), 1);
        assert_eq!(turn_at(40, &rows), 2);
        // Before the first prompt, the end of an answer whose prompt is not
        // loaded, goes with the first turn.
        assert_eq!(turn_at(0, &rows), 0);
    }

    #[test]
    fn a_shared_tick_is_lit_by_any_of_its_turns_and_goes_to_the_first() {
        let rows: Vec<usize> = (0..100).collect();
        let rail = rail(&rows, Some(50), 300.).unwrap();
        let lit: Vec<&Tick> = rail.ticks.iter().filter(|tick| tick.lit).collect();
        assert_eq!(lit.len(), 1);
        assert!(lit[0].turn <= 50);
        assert_eq!(
            tick_of(lit[0].turn, 100, rail.ticks.len()),
            tick_of(50, 100, rail.ticks.len())
        );
    }

    #[test]
    fn an_answer_previews_as_plain_text() {
        assert_eq!(
            plain("## Done\n\nI fixed `parse` in **two** places.\n- See [the docs](https://x.dev)"),
            "Done I fixed parse in two places. See the docs"
        );
    }

    #[test]
    fn the_preview_is_the_first_line_with_words() {
        assert_eq!(preview("\n  Fix the build\nthen test"), "Fix the build");
        assert_eq!(preview(""), "");
    }
}
