//! What the conversation shows on screen and how far it is loaded, for a
//! benchmark to check that the frames it times are the right ones
//! ([`crate::perf`]). Nothing here runs without the frame log.

use serde_json::{Value, json};
use tern_conversation::Author;
use tern_conversation_view::steps::{GroupShape, Step, StepDetail};

use super::*;

#[cfg(test)]
mod tests;

/// How much of the end of a text tells it apart, in characters.
const END: usize = 24;
/// How far apart the colors are that say what a page's picture holds, in CSS
/// pixels, and where across the page they are read.
const COLORS: f32 = 20.;
const ACROSS: [f32; 2] = [0.25, 0.75];
/// The most room a row has over what it draws, as the first one has. A step of
/// a scroll is longer, so a page drawn in the frame before is not within it.
const ROOM_ABOVE: Pixels = px(12.);
/// How far beside the rows the pointer stands while a benchmark scrolls, clear
/// of the scrollbar.
const BESIDE: Pixels = px(6.);

/// The messages the server holds beyond those loaded.
pub(crate) enum Older<'a> {
    None,
    /// None of them is on its way.
    There,
    Coming,
    /// Why the last page of them did not load.
    Failed(&'a str),
}

impl ThreadView {
    /// Opens every turn, group of steps and step of the loaded conversation,
    /// as a press on each does.
    pub(crate) fn unfold(&mut self, cx: &mut Context<Self>) {
        let conversation = self.conversation.clone();
        let rows = conversation.read(cx).rows().clone();
        for row in rows.iter() {
            if let Row::Turn {
                key, open: false, ..
            } = row
            {
                conversation.update(cx, |this, cx| conversation::toggle_turn(this, key, cx));
            }
        }
        let rows = conversation.read(cx).rows().clone();
        for row in rows.iter() {
            if let Row::Work(group) = row
                && !group.open
                && group.shape != GroupShape::Single
            {
                conversation.update(cx, |this, cx| {
                    conversation::toggle_group(this, &group.id, cx)
                });
            }
        }
        let rows = conversation.read(cx).rows().clone();
        for (at, row) in rows.iter().enumerate() {
            let Row::Work(group) = row else {
                continue;
            };
            for step in group.steps.iter().filter(|step| step.opens()) {
                if !conversation.read(cx).is_expanded(&step.id) {
                    conversation.update(cx, |this, cx| {
                        conversation::toggle_step(this, step.id.clone(), step.need(), at, cx)
                    });
                }
            }
        }
    }

    pub(crate) fn older<'a>(&self, cx: &'a App) -> Older<'a> {
        let thread = &self.conversation.read(cx).thread;
        match thread.older_error() {
            _ if thread.loading_older() => Older::Coming,
            Some(error) => Older::Failed(error),
            None if thread.has_older() => Older::There,
            None => Older::None,
        }
    }

    /// Whether the first loaded row is at the top of the view.
    pub(crate) fn is_at_top(&self, cx: &App) -> bool {
        let scroller = self.conversation.read(cx).scroller();
        let top = scroller.read(cx).logical_scroll_top();
        top.item_ix == 0 && top.offset_in_item <= px(0.)
    }

    /// The rows with any of them in view, by their place among all, and where
    /// each was laid out last.
    fn in_view(&self, cx: &App) -> Vec<(usize, Bounds<Pixels>)> {
        let conversation = self.conversation.read(cx);
        let scroller = conversation.scroller().read(cx);
        let view = scroller.viewport();
        (scroller.logical_scroll_top().item_ix..conversation.rows().len())
            .map_while(|at| Some((at, scroller.item_bounds(at)?)))
            .take_while(|(_, bounds)| bounds.top() < view.bottom())
            .filter(|(_, bounds)| bounds.bottom() > view.top())
            .collect()
    }

    /// The rows in view, and where each ends. The first loaded row loses the
    /// room above it as a page lands, so its top moves and its text does not.
    pub(crate) fn rows_in_view(&self, cx: &App) -> Vec<(SharedString, Pixels)> {
        let rows = self.conversation.read(cx).rows();
        (self.in_view(cx).into_iter())
            .map(|(at, bounds)| (rows[at].id().clone(), bounds.bottom()))
            .collect()
    }

    /// Whether the thread is there and every row in view shows all it holds.
    pub(crate) fn fills_view(&self, cx: &App) -> bool {
        let view = self.conversation.read(cx).scroller().read(cx).viewport();
        let rows = self.in_view(cx);
        let last = self.conversation.read(cx).rows().len().checked_sub(1);
        self.conversation.read(cx).blank().is_none()
            && rows
                .last()
                .is_some_and(|(at, bounds)| Some(*at) == last || bounds.bottom() >= view.bottom())
            && self.missing(cx) == 0
    }

    /// Whether all that is loaded shows as it will stay, and nothing more of it
    /// is on its way.
    pub(crate) fn is_whole(&self, cx: &App) -> bool {
        !self.conversation.read(cx).thread.loading_older()
            && self.pages.read(cx).are_pictured(cx)
            && (self.conversation.read(cx).rows().iter()).all(|row| self.row_is_whole(row, cx))
    }

    /// How many rows in view show less than they hold.
    pub(crate) fn missing(&self, cx: &App) -> usize {
        (self.in_view(cx).into_iter())
            .filter(|(at, bounds)| !self.is_shown(*at, *bounds, cx))
            .count()
    }

    /// Whether the row laid out at `bounds` in the last frame shows all it holds
    /// there. A page has to be drawn in that frame too, not only be pictured.
    fn is_shown(&self, at: usize, bounds: Bounds<Pixels>, cx: &App) -> bool {
        let row = &self.conversation.read(cx).rows()[at];
        let drawn = match row {
            Row::Page { attachment, .. } => (self.pages.read(cx).shown_picture(attachment, cx))
                .and_then(|picture| picture.drawn_at())
                .is_some_and(|drawn| (drawn.top() - bounds.top()).abs() < ROOM_ABOVE),
            _ => true,
        };
        drawn && self.row_is_whole(row, cx)
    }

    /// Whether the row shows all it holds: a long answer is parsed beside the
    /// window, the output of a step comes once it is opened, and a page has to
    /// be pictured first.
    fn row_is_whole(&self, row: &Row, cx: &App) -> bool {
        match row {
            Row::Message {
                id,
                author: Author::Assistant,
                text,
                ..
            }
            | Row::Plan { id, markdown: text } => {
                text.trim().is_empty() || self.drawn_text(id, cx).is_some()
            }
            Row::Work(group) => !(group.steps.iter())
                .any(|step| step.fetch && self.conversation.read(cx).is_expanded(&step.id)),
            Row::Page { attachment, .. } => {
                self.pages.read(cx).shown_picture(attachment, cx).is_some()
            }
            _ => true,
        }
    }

    /// The text the answer or plan `id` is drawn with, once it is parsed.
    fn drawn_text(&self, id: &SharedString, cx: &App) -> Option<String> {
        let text = self.conversation.read(cx).kept_text(id)?;
        let text = text.read(cx).rendered_text();
        (!text.is_empty()).then(|| end(text.as_str()))
    }

    /// Beside the rows and left of the scrollbar, where the wheel scrolls the
    /// conversation and no row or page shows what it does under the pointer.
    pub(crate) fn beside_rows(&self, window: &Window, cx: &App) -> Point<Pixels> {
        let view = self.conversation.read(cx).scroller().read(cx).viewport();
        let gutter = self.conversation.read(cx).gutter();
        let gutters = gutter.to_pixels(window.rem_size()) * 2.;
        let room = view.size.width - self.card_room;
        let lane = column_width(cx).map_or(room, |width| width.min(room - gutters));
        point(
            view.left() + (room + lane.min(room - gutters)) / 2. + BESIDE,
            view.center().y,
        )
    }

    /// What the conversation shows, as it was laid out last: the place and
    /// size of the view, how long its display shows a frame, in milliseconds, if
    /// it says, how many rows there are, whether the server holds older ones,
    /// the `items` of the thread all of its rows hold, in view or not, with the
    /// `end` of the text each is drawn with, and the rows in view, each with
    ///
    /// - its place and height, in the points of the window,
    /// - the ids of the items it holds,
    /// - whether it shows all it holds, and
    /// - for a page the picture that shows it ([`Self::page`]).
    pub(crate) fn shown(&self, window: &Window, cx: &App) -> Value {
        let view = self.conversation.read(cx).scroller().read(cx).viewport();
        let rows = self.conversation.read(cx).rows();
        let items = |row| self.items(row, cx).into_iter();
        let refresh = window.refresh_interval(cx);
        json!({
            "top": f32::from(view.top()),
            "width": f32::from(view.size.width),
            "height": f32::from(view.size.height),
            "scale": window.scale_factor(),
            "refresh": refresh.map(|refresh| refresh.as_secs_f64() * 1000.),
            "count": rows.len(),
            "older": self.conversation.read(cx).thread.has_older(),
            "items": (rows.iter().flat_map(items))
                .map(|(id, end)| json!({ "id": id.as_ref(), "end": end }))
                .collect::<Vec<_>>(),
            "rows": (self.in_view(cx).into_iter())
                .map(|(at, bounds)| json!({
                    "top": f32::from(bounds.top()),
                    "height": f32::from(bounds.size.height),
                    "items": items(&rows[at]).map(|(id, _)| id.to_string()).collect::<Vec<_>>(),
                    "whole": self.is_shown(at, bounds, cx),
                    "page": self.page(&rows[at], cx),
                }))
                .collect::<Vec<_>>(),
        })
    }

    /// The items of the thread a row holds, each with the end of the text it is
    /// drawn with: none for an answer until it is parsed, a step until it is
    /// open and has what it shows, and a page.
    fn items(&self, row: &Row, cx: &App) -> Vec<(SharedString, Option<String>)> {
        match row {
            Row::Message {
                id,
                author: Author::User,
                text,
                ..
            } => vec![(id.clone(), Some(end(text)))],
            Row::Message { id, .. } | Row::Plan { id, .. } => {
                vec![(id.clone(), self.drawn_text(id, cx))]
            }
            Row::Page { id, .. } => vec![(id.clone(), None)],
            Row::Work(group) => (group.steps.iter())
                .map(|step| {
                    let shows = group.open || group.shape == GroupShape::Single;
                    let open = shows && self.conversation.read(cx).is_expanded(&step.id);
                    let detail = open.then(|| detail(step)).flatten();
                    (step.id.clone(), detail.map(end))
                })
                .collect(),
            _ => Vec::new(),
        }
    }

    /// The picture a page shows as: its height, and its colors `every` so many
    /// CSS pixels down it, at each of [`ACROSS`]. Or why there is none.
    fn page(&self, row: &Row, cx: &App) -> Option<Value> {
        let Row::Page { attachment, .. } = row else {
            return None;
        };
        let Some(picture) = self.pages.read(cx).shown_picture(attachment, cx) else {
            return Some(json!({ "lacks": self.pages.read(cx).picture_waits_for(attachment, cx) }));
        };
        let colors = ACROSS.map(|across| {
            let colors = picture.colors(across, COLORS);
            (colors.iter())
                .map(|color| format!("{color:08x}"))
                .collect::<Vec<_>>()
        });
        Some(json!({
            "height": f32::from(picture.height()),
            "every": COLORS,
            "colors": colors,
        }))
    }
}

/// The text of what an open step shows, its output where it has one.
fn detail(step: &Step) -> Option<&str> {
    Some(match step.detail.as_ref()? {
        StepDetail::Command { output, .. } => output.as_ref()?.text.as_str(),
        StepDetail::Tool { output, .. } => output.as_ref()?.as_str(),
        StepDetail::Text(text) => text,
        StepDetail::Code(text) | StepDetail::Diff(text) | StepDetail::Lines(text) => text.as_str(),
    })
}

fn end(text: &str) -> String {
    let text = text.trim_end();
    let from = (text.char_indices().rev())
        .nth(END - 1)
        .map_or(0, |(at, _)| at);
    text[from..].to_owned()
}
