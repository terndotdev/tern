//! A single pointer event can cross an unmeasured reply. Resolve nearby
//! destinations by row and offset before painting, even when motion events
//! arrived together. Far seeks still use the list's index of height hints.

use gpui_kit::*;

use super::scrollbar::Range;

// Bound the extra layout work independently of the history length. Reuse
// this run for subsequent inputs until the reader leaves it.
const RUN: usize = 16;

#[derive(Clone, Copy)]
pub(super) struct Drag {
    thumb: Range,
    list: Range,
    start: usize,
    prefix: Pixels,
    heights: [Pixels; RUN],
    count: usize,
}

fn row(index: usize) -> ListOffset {
    ListOffset {
        item_ix: index,
        offset_in_item: px(0.),
    }
}

impl Drag {
    pub(super) fn measure(
        list: &ListState,
        thumb: Range,
        up: bool,
        first: usize,
        padding: Pixels,
        mut height: impl FnMut(usize) -> Pixels,
    ) -> Self {
        let anchor = list.logical_scroll_top();
        let current = -list.scroll_px_offset_for_scrollbar().y;
        let start = if up {
            anchor.item_ix.saturating_sub(RUN - 1)
        } else {
            anchor.item_ix
        }
        .max(first);
        let end = (start + RUN).min(list.item_count());
        // Query the index at the boundaries, before replacing the hints
        // inside the run. Only the final destination is painted.
        let offset = |index| {
            list.scroll_to(row(index));
            -list.scroll_px_offset_for_scrollbar().y
        };
        // On prepend the old first row loses its padding. The bottom
        // of its new predecessor now occupies those pixels.
        let origin = if first == 0 {
            px(0.)
        } else {
            offset(first) - padding
        };
        let suffix = list.max_offset_for_scrollbar().y - offset(end);
        let prefix = offset(start) - origin;
        let mut heights = [px(0.); RUN];
        let mut total = prefix;
        let mut top = current - origin;
        for index in start..end {
            if index == anchor.item_ix {
                top = total + anchor.offset_in_item;
            }
            let h = list
                .bounds_for_item(index)
                .map_or_else(|| height(index), |b| b.size.height);
            heights[index - start] = h;
            total += h;
        }
        let max = (total + suffix).max(px(0.));
        Self {
            thumb,
            list: Range {
                top: top.clamp(px(0.), max),
                max,
            },
            start,
            prefix,
            heights,
            count: end - start,
        }
    }

    pub(super) fn seek(self, list: &ListState, thumb: Pixels) -> bool {
        let mut offset = self.thumb.map(thumb, self.list) - self.prefix;
        if offset < px(0.) {
            list.scroll_to(row(self.start));
            list.scroll_by(offset);
            return false;
        }
        for (index, height) in self.heights[..self.count].iter().enumerate() {
            if offset < *height {
                list.scroll_to(ListOffset {
                    item_ix: self.start + index,
                    offset_in_item: offset,
                });
                return true;
            }
            offset -= *height;
        }
        list.scroll_to(row(self.start + self.count));
        list.scroll_by(offset);
        false
    }
}
