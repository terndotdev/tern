//! Places in a whole of which the list holds only the end. The rest comes a
//! page at a time.
//!
//! The whole is counted in parts of about the same size, such as the turns of
//! a conversation, since nobody knows how high the missing rows are. The rows
//! of a page share the parts they brought, by their estimated heights. So a
//! page takes the very place its parts had before it landed, and neither that
//! nor a row that is laid out for the first time moves another place.

use std::ops::Range;

use gpui_kit::{Pixels, px};

use super::{HeightAt, RowEstimate};

/// What a row counts for in a list that estimates none.
const HEIGHT: Pixels = px(100.);

/// Rows that landed together, and the parts they share.
#[derive(Debug, Clone, PartialEq)]
struct Page {
    rows: usize,
    parts: f32,
}

pub(super) struct Whole {
    /// The parts above the first row.
    above: f32,
    /// As last told: whole parts, where `above` can end amid one.
    told: usize,
    pages: Vec<Page>,
    /// What tells each row's height at any width, once it is asked for. A
    /// window's edge that is dragged brings another width every frame, and to
    /// read every row again would hold each of them up.
    estimates: Vec<Option<HeightAt>>,
    /// The heights they tell at `width`.
    heights: Vec<Option<Pixels>>,
    width: Pixels,
    /// The rows a splice put at the start and those it put at the end, until
    /// told what they brought.
    landed: usize,
    joined: usize,
}

impl Whole {
    /// `rows` hold the last `held` parts, with `above` before them.
    pub(super) fn new(rows: usize, above: usize, held: usize) -> Self {
        let mut whole = Self {
            above: above as f32,
            told: above,
            pages: vec![Page { rows, parts: 0. }],
            estimates: (0..rows).map(|_| None).collect(),
            heights: vec![None; rows],
            width: px(0.),
            landed: 0,
            joined: 0,
        };
        whole.share(held);
        whole
    }

    pub(super) fn splice(&mut self, old: Range<usize>, count: usize) {
        if old.start == 0 {
            self.landed = count.saturating_sub(old.len());
        } else if old.end == self.heights.len() {
            self.joined = count;
        }
        let mut start = 0;
        let mut into = None;
        for (index, page) in self.pages.iter_mut().enumerate() {
            let end = start + page.rows;
            if into.is_none() && old.start <= end {
                into = Some(index);
            }
            page.rows -= old.end.min(end).saturating_sub(old.start.max(start));
            start = end;
        }
        self.pages[into.unwrap_or(0)].rows += count;
        if self.pages.iter().any(|page| page.rows > 0) {
            self.pages.retain(|page| page.rows > 0);
        }
        self.heights
            .splice(old.clone(), std::iter::repeat_n(None, count));
        self.estimates.splice(old, (0..count).map(|_| None));
    }

    /// Says how many parts there are now, once the rows changed.
    pub(super) fn tell(&mut self, above: usize, held: usize) {
        let landed = std::mem::take(&mut self.landed);
        let now = above as f32;
        if landed > 0 && above <= self.told {
            // Rows that brought no part to its start are more of the one the
            // rows began amid. How much is left of it, nobody knows: they
            // take half, so there is always room for more.
            let parts = if now < self.above {
                self.above - now
            } else {
                (self.above - (now - 1.).max(0.)) / 2.
            };
            self.above -= parts;
            self.pages[0].rows -= landed;
            let page = Page {
                rows: landed,
                parts,
            };
            self.pages.insert(0, page);
            self.pages.retain(|page| page.rows > 0);
        } else if above != self.told {
            // Those not loaded went, as on a rewind.
            self.above = now;
        }
        self.told = above;
        self.share(held);
    }

    /// Gives the rows that joined at the end the parts they brought, or takes
    /// from the last rows those that went.
    fn share(&mut self, held: usize) {
        let joined = std::mem::take(&mut self.joined);
        let total = (self.told + held) as f32;
        if self.above >= total {
            // Rows with no start of a part among them are the end of one.
            self.above = (total - 0.5).max(0.);
        }
        let mut more = total - self.above - self.pages.iter().map(|page| page.parts).sum::<f32>();
        while let [.., before, last] = &mut self.pages[..]
            && last.parts + more <= 0.
        {
            before.rows += last.rows;
            more += last.parts;
            self.pages.pop();
        }
        let Some(last) = self.pages.last_mut() else {
            return;
        };
        if more > 0. && (1..last.rows).contains(&joined) {
            // The rows before them keep their places.
            last.rows -= joined;
            self.pages.push(Page {
                rows: joined,
                parts: more,
            });
        } else {
            last.parts += more;
        }
    }

    /// Estimates the heights not known at this width.
    pub(super) fn estimate(&mut self, width: Pixels, estimate: Option<&RowEstimate>) {
        if self.width != width {
            self.width = width;
            self.heights.fill(None);
        }
        let rows = self.heights.iter_mut().zip(&mut self.estimates);
        for (index, (height, at)) in rows.enumerate() {
            height.get_or_insert_with(|| {
                estimate
                    .map_or(HEIGHT, |estimate| {
                        at.get_or_insert_with(|| estimate(index))(width)
                    })
                    .max(px(1.))
            });
        }
    }

    /// Asks for the heights in `rows` again, which changed.
    pub(super) fn forget(&mut self, rows: Range<usize>) {
        self.estimates[rows.clone()].fill_with(|| None);
        self.heights[rows].fill(None);
    }

    pub(super) fn above(&self) -> f32 {
        self.above
    }

    pub(super) fn total(&self) -> f32 {
        self.above + self.pages.iter().map(|page| page.parts).sum::<f32>()
    }

    /// How high the whole is by the rows it holds.
    pub(super) fn height(&self) -> Pixels {
        let held = self.total() - self.above;
        self.high(0..self.heights.len()) * (self.total() / held.max(f32::EPSILON))
    }

    fn high(&self, rows: Range<usize>) -> Pixels {
        self.heights[rows]
            .iter()
            .map(|height| height.unwrap_or(HEIGHT))
            .sum()
    }

    /// The parts before a point in `row`, `fraction` of the way through it.
    pub(super) fn place(&self, row: usize, fraction: f32) -> f32 {
        let mut parts = self.above;
        let mut start = 0;
        for page in &self.pages {
            let end = start + page.rows;
            if row < end {
                let into = self.high(start..row) + self.high(row..row + 1) * fraction;
                return parts + page.parts * (into / self.high(start..end));
            }
            parts += page.parts;
            start = end;
        }
        parts
    }

    /// The row a place is in and how far through it, or `None` while it is
    /// not loaded.
    pub(super) fn find(&self, place: f32) -> Option<(usize, f32)> {
        let mut parts = place - self.above;
        if parts < 0. {
            return None;
        }
        let mut start = 0;
        for page in &self.pages {
            let end = start + page.rows;
            if parts < page.parts {
                let mut into = self.high(start..end) * (parts / page.parts);
                for row in start..end {
                    let height = self.high(row..row + 1);
                    if into < height {
                        return Some((row, into / height));
                    }
                    into -= height;
                }
                return Some((end, 0.));
            }
            parts -= page.parts;
            start = end;
        }
        Some((start, 0.))
    }

    /// The parts in the last `height` pixels, by the estimates.
    pub(super) fn last(&self, height: Pixels) -> f32 {
        let mut left = height;
        for row in (0..self.heights.len()).rev() {
            let high = self.high(row..row + 1);
            if left <= high {
                return self.total() - self.place(row, 1. - left / high);
            }
            left -= high;
        }
        self.total() - self.above
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::rc::Rc;

    use super::{HeightAt, Pixels, Whole, px};

    /// Rows of uneven heights, by the number each has from the end.
    fn whole(rows: usize, above: usize, held: usize) -> Whole {
        let mut whole = Whole::new(rows, above, held);
        estimate(&mut whole);
        whole
    }

    fn estimate(whole: &mut Whole) {
        let rows = whole.heights.len();
        let high = move |row: usize| {
            let height = px([60., 900., 60., 200.][(rows - row) % 4]);
            Box::new(move |_| height) as HeightAt
        };
        whole.estimate(px(600.), Some(&high));
    }

    fn near(a: f32, b: f32) -> bool {
        (a - b).abs() < 0.001
    }

    #[test]
    fn a_page_takes_the_place_its_parts_had() {
        let mut whole = whole(20, 70, 10);
        assert_eq!((whole.place(0, 0.), whole.total()), (70., 80.));
        let reader = whole.place(7, 0.3);
        assert!(reader > 70. && reader < 80.);
        for (above, rows) in [(50, 40), (30, 13), (0, 61)] {
            let held = whole.heights.len();
            whole.splice(0..0, rows);
            whole.tell(above, 80 - above);
            estimate(&mut whole);
            assert!(near(whole.total(), 80.));
            assert!(near(whole.place(0, 0.), above as f32));
            // The rows that were there, the reader's among them, stay.
            let first = whole.heights.len() - held;
            assert!(near(whole.place(whole.heights.len() - 13, 0.3), reader));
            assert!(near(
                whole.place(first, 0.),
                whole.pages[0].parts + above as f32
            ));
        }
    }

    #[test]
    fn a_place_leads_back_to_its_row_and_to_none_before_it_is_loaded() {
        let whole = whole(20, 70, 10);
        for row in 0..20 {
            for fraction in [0., 0.25, 0.9] {
                let (found, at) = whole.find(whole.place(row, fraction)).unwrap();
                assert!(near(found as f32 + at, row as f32 + fraction));
            }
        }
        assert_eq!(whole.find(69.9), None);
        assert_eq!(whole.find(80.), Some((20, 0.)));
        assert!(whole.last(px(1.)) < whole.last(px(2000.)));
        assert!(near(whole.last(px(1e9)), 10.));
    }

    #[test]
    fn pages_with_no_start_of_a_part_leave_room_for_the_rest_of_it() {
        // Two long turns, and the rows are the end of the second.
        let mut whole = whole(77, 2, 0);
        let mut first = whole.place(0, 0.);
        assert!(first > 1. && first < 2.);
        for _ in 0..3 {
            let rows = whole.heights.len();
            whole.splice(0..0, 77);
            whole.tell(2, 0);
            estimate(&mut whole);
            assert!(near(whole.place(77, 0.), first));
            assert_eq!(whole.heights.len(), rows + 77);
            let now = whole.place(0, 0.);
            assert!(now > 1. && now < first);
            first = now;
        }
        // Its question lands, with the first turn.
        whole.splice(0..0, 9);
        whole.tell(0, 2);
        estimate(&mut whole);
        assert!(near(whole.place(9, 0.), first));
        assert_eq!(whole.place(0, 0.), 0.);
        // What came before the first question has no place above it.
        whole.splice(0..0, 5);
        whole.tell(0, 2);
        estimate(&mut whole);
        assert!(whole.place(0, 0.) == 0. && whole.place(5, 0.) == 0.);
        assert_eq!(whole.find(0.), Some((5, 0.)));
        assert!(near(whole.total(), 2.));
    }

    #[test]
    fn a_new_width_reads_no_row_again() {
        let read = Rc::new(Cell::new(0));
        let reads = read.clone();
        let high = move |row: usize| {
            reads.set(reads.get() + 1);
            Box::new(move |width: Pixels| width * (row + 1) as f32) as HeightAt
        };
        let mut whole = Whole::new(20, 70, 10);
        for width in [600., 380., 900.] {
            whole.estimate(px(width), Some(&high));
            assert_eq!(whole.high(3..5), px(width * 9.));
        }
        assert_eq!(read.get(), 20);
        // Only those that changed or came are.
        whole.forget(19..20);
        whole.splice(0..0, 5);
        whole.estimate(px(380.), Some(&high));
        assert_eq!(read.get(), 26);
    }

    #[test]
    fn parts_that_join_or_go_change_only_the_end() {
        let mut whole = whole(20, 70, 10);
        whole.splice(0..0, 40);
        whole.tell(50, 30);
        estimate(&mut whole);
        // A question joins, then its answer, which grows. The newest rows
        // before it are where they were.
        whole.heights[50..60].fill(Some(px(300.)));
        let place = whole.place(57, 0.5);
        whole.splice(60..60, 1);
        whole.tell(50, 31);
        for (rows, height) in [(1, 60.), (0, 900.)] {
            whole.splice(61..62 - rows, 1);
            whole.tell(50, 31);
            whole.heights[60..].fill(Some(px(height)));
            assert!(near(whole.place(57, 0.5), place));
            assert!(near(whole.place(60, 0.), 80.) && near(whole.total(), 81.));
        }
        // A turn folds and one opens.
        whole.splice(3..9, 1);
        whole.tell(50, 31);
        whole.splice(30..31, 12);
        whole.tell(50, 31);
        estimate(&mut whole);
        assert!(near(whole.total(), 81.) && near(whole.place(0, 0.), 50.));
        // A rewind takes the newest page and some of the one before.
        let rows = whole.heights.len();
        whole.splice(30..rows, 0);
        whole.tell(50, 12);
        estimate(&mut whole);
        assert!(near(whole.total(), 62.) && near(whole.place(30, 0.), 62.));
        // And one of rows not loaded, made elsewhere.
        whole.tell(4, 0);
        assert!(whole.total() == 4. && whole.above() < 4.);
    }
}
