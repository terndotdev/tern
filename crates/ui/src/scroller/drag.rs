//! Keep one map from the thumb to logical rows for the whole drag. A
//! layout on the way to a destination must not change which row it is.
//! Only the fraction within the target row needs its actual height.

use gpui_kit::*;

use super::RowEstimate;
use super::scrollbar::Range;

pub(super) struct Drag {
    thumb: Range,
    list: Range,
    // The leading edge of each row, then the end of the last row.
    edges: Vec<Pixels>,
}

impl Drag {
    pub(super) fn new(
        list: &ListState,
        thumb: Range,
        first: usize,
        width: Pixels,
        estimate: Option<&RowEstimate>,
        height: &mut impl FnMut(usize) -> Pixels,
    ) -> Self {
        let anchor = list.logical_scroll_top();
        let mut edges = Vec::with_capacity(list.item_count() - first + 1);
        let mut total = px(0.);
        // Lists without text hints get a bounded sample around the reader.
        let start = anchor.item_ix.saturating_sub(15);
        let mut top = px(0.);
        for index in first..list.item_count() {
            edges.push(total);
            let h = if index == anchor.item_ix {
                top = total + anchor.offset_in_item;
                height(index)
            } else if let Some(estimate) = estimate {
                estimate(index, width)
            } else if (start..start + 16).contains(&index) {
                height(index)
            } else {
                px(100.)
            };
            total += h.max(px(1.));
        }
        edges.push(total);
        // At the tail we already know the last possible top. Otherwise
        // walk just the last viewport to find it in the same coordinates.
        // The rows the reader was at can be gone, which leaves them there.
        let at_end = anchor.item_ix >= list.item_count();
        let max = if list.is_following_tail() && !at_end {
            top
        } else {
            let mut left = list.viewport_bounds().size.height;
            let mut bottom = px(0.);
            for i in (0..edges.len() - 1).rev() {
                let h = height(first + i);
                if h >= left && h > px(0.) {
                    bottom = edges[i] + (edges[i + 1] - edges[i]) * (1. - left / h);
                    break;
                }
                left -= h;
            }
            bottom.max(top)
        };
        Self {
            thumb,
            list: Range {
                top: if at_end { max } else { top },
                max,
            },
            edges,
        }
    }

    pub(super) fn seek(
        &self,
        list: &ListState,
        thumb: Pixels,
        first: usize,
        padding: Pixels,
        height: &mut impl FnMut(usize) -> Pixels,
    ) {
        let target = self.thumb.map(thumb, self.list);
        let index = self
            .edges
            .partition_point(|edge| *edge <= target)
            .saturating_sub(1)
            .min(self.edges.len() - 2);
        let row = first + index;
        let fraction = (target - self.edges[index]) / (self.edges[index + 1] - self.edges[index]);
        let h = height(row);
        // When a page lands the former first row loses its top padding.
        // Those pixels now belong to the end of its new predecessor.
        let inset = if first > 0 && index == 0 {
            padding
        } else {
            px(0.)
        };
        let mut offset = (h + inset) * fraction - inset;
        let mut item_ix = row;
        if offset < px(0.) {
            // scroll_by would use an estimate for this newly loaded row.
            item_ix -= 1;
            offset += height(item_ix);
        }
        // Ignore rounding noise around a half-pixel when converting from
        // the kit's content extent through the estimated extent to a row.
        list.scroll_to(ListOffset {
            item_ix,
            offset_in_item: (offset.max(px(0.)) * 64.).round() / 64.,
        });
    }
}
