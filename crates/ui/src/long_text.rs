//! A text of many lines, such as a command's output or a change, that lays out
//! only the lines in view.
//!
//! GPUI's own text shapes all of its lines, and keeps each only from one frame to
//! the next. So the hundreds of lines a step of the conversation can show were
//! shaped again in the frame its row came into view, which held it up (#1737).
//!
//! It is as tall as the same text in GPUI's own element, to the pixel: a list
//! places its rows by their heights. A line wraps as GPUI wraps it, so one that
//! could be wider than the text has to be shaped to know its rows. Most lines
//! are short and in a few characters whose widths are known, and need not be.

use std::cell::{OnceCell, RefCell};
use std::collections::VecDeque;
use std::ops::{Range, RangeInclusive};
use std::rc::Rc;

use gpui_kit::*;

#[cfg(test)]
mod tests;

/// A text and what is known of its lines, which its copies share. A row that
/// did not change keeps it, so a text that comes back into view is not measured
/// again.
#[derive(Clone, Default)]
pub struct LongText {
    text: SharedString,
    known: Rc<Known>,
}

#[derive(Default)]
struct Known {
    lines: OnceCell<Box<[Range<usize>]>>,
    /// For the last [`MEASURES`] widths and fonts.
    rows: RefCell<Measured>,
    /// The number of its first lines that another text began with, and the rows
    /// of that one.
    before: Option<(usize, Measured)>,
}

type Measured = VecDeque<(Measure, Rc<Rows>)>;

/// How many measures of a text are known at once. A flex container asks for its
/// own width in each frame, too, besides its height at the width it gets.
const MEASURES: usize = 2;

/// What the rows of a text depend on, but for the weight and slant of its
/// parts, which are always the same for one text.
#[derive(Clone, PartialEq)]
struct Measure {
    font: Font,
    font_size: Pixels,
    wrap_width: Option<Pixels>,
}

/// How many rows the lines of a text take once they are wrapped.
struct Rows {
    /// The rows of each line, or nothing while every line is one row.
    wrapped: Option<Box<[usize]>>,
    /// How wide the widest line is, for a text that does not wrap.
    width: Pixels,
}

impl LongText {
    pub fn new(text: impl Into<SharedString>) -> Self {
        Self {
            text: text.into(),
            known: Rc::default(),
        }
    }

    /// `text` with what `old` knows of it, when that is the same text.
    pub fn shared(old: Option<&Self>, text: &str) -> Self {
        match old {
            Some(old) if old.text.as_ref() == text => old.clone(),
            _ => Self::new(text.to_owned()),
        }
    }

    /// `text`, whose first `alike` bytes are the same as those of `old`, in the
    /// same styles. An output that streams in keeps what is known of the lines it
    /// had, so each chunk costs what it adds.
    pub fn continuing(old: &Self, text: impl Into<SharedString>, alike: usize) -> Self {
        let text = text.into();
        let whole = text.as_bytes()[..alike]
            .iter()
            .filter(|byte| **byte == b'\n');
        let before = Some((whole.count(), old.known.rows.borrow().clone()));
        let known = Known {
            before,
            ..Known::default()
        };
        Self {
            text,
            known: Rc::new(known),
        }
    }

    pub fn as_str(&self) -> &str {
        &self.text
    }

    /// The text without its line breaks, as GPUI splits it.
    fn lines(&self) -> &[Range<usize>] {
        self.known.lines.get_or_init(|| {
            let mut start = 0;
            (self.text.split('\n'))
                .map(|line| {
                    let range = start..start + line.len();
                    start = range.end + 1;
                    range
                })
                .collect()
        })
    }
}

impl std::fmt::Debug for LongText {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.text.fmt(f)
    }
}

impl PartialEq for LongText {
    fn eq(&self, other: &Self) -> bool {
        self.text == other.text
    }
}

impl From<&'static str> for LongText {
    fn from(text: &'static str) -> Self {
        Self::new(text)
    }
}

impl Rows {
    fn of(&self, line: usize) -> usize {
        self.wrapped.as_ref().map_or(1, |wrapped| wrapped[line])
    }
}

/// The styles of a part of a text, given by its place in the whole, which only
/// the parts in view are asked for. Their ranges count from the start of the
/// part.
type Styles = Rc<dyn Fn(Range<usize>, &App) -> Vec<(Range<usize>, HighlightStyle)>>;

/// Draws a [`LongText`] in the text style around it. It is as wide as what it
/// is in, as a block is, and never cut short to a number of lines.
pub struct LongTextView {
    text: LongText,
    styles: Option<Styles>,
    blocks: bool,
    layout: Rc<RefCell<Option<Layout>>>,
}

/// How the text was laid out for the frame.
struct Layout {
    measure: Measure,
    rows: Rc<Rows>,
    line_height: Pixels,
    style: TextStyle,
    /// The pixels the display has to a point, when each line is a block.
    blocks: Option<f32>,
}

impl Layout {
    /// The lines and where each starts and ends, from `top`.
    ///
    /// They are added up one after the other, as GPUI adds up the lines of a
    /// text and the blocks in one. Where a display has one and a half pixels to
    /// a point, a product differs from that in its last digits, and a line or
    /// the row as a whole then lands on another pixel.
    fn places(&self, lines: usize, top: Pixels) -> impl Iterator<Item = (usize, Range<Pixels>)> {
        let mut pixels = 0.;
        (0..lines).scan(top, move |at, line| {
            let start = *at;
            let height = self.line_height * self.rows.of(line) as f32;
            *at = match self.blocks {
                // GPUI has a block end on a whole pixel.
                Some(scale) => {
                    pixels += (f32::from(height) * scale).ceil();
                    top + px(pixels / scale)
                }
                None => start + height,
            };
            Some((line, start..*at))
        })
    }

    fn size(&self, lines: usize) -> Size<Pixels> {
        let end = self.places(lines, px(0.)).last();
        let height = end.map_or(px(0.), |(_, place)| place.end);
        // GPUI rounds the height up to a whole pixel, which it already is for
        // blocks, give or take the last digits.
        let spare = self.blocks.map_or(px(0.), |scale| px(0.25 / scale));
        let width = self.measure.wrap_width.unwrap_or(self.rows.width);
        size(width, height - spare)
    }
}

impl LongTextView {
    pub fn new(text: LongText) -> Self {
        Self {
            text,
            styles: None,
            blocks: false,
            layout: Rc::default(),
        }
    }

    /// Places each line as a block, as when each is an element of its own.
    pub fn blocks(mut self) -> Self {
        self.blocks = true;
        self
    }

    /// Draws parts of the text in styles of their own.
    pub fn styled(
        mut self,
        styles: impl Fn(Range<usize>, &App) -> Vec<(Range<usize>, HighlightStyle)> + 'static,
    ) -> Self {
        self.styles = Some(Rc::new(styles));
        self
    }
}

/// The runs of the line at `line` of a text in `style`, as GPUI makes them of a
/// whole text.
fn runs(line: &Range<usize>, styles: Option<&Styles>, style: &TextStyle, cx: &App) -> Vec<TextRun> {
    let mut runs = Vec::new();
    let mut end = 0;
    for (range, highlight) in styles.map_or_else(Vec::new, |styles| styles(line.clone(), cx)) {
        if end < range.start {
            runs.push(style.to_run(range.start - end));
        }
        runs.push(style.clone().highlight(highlight).to_run(range.len()));
        end = range.end;
    }
    if end < line.len() {
        runs.push(style.to_run(line.len() - end));
    }
    runs
}

/// Shapes a line of `text`, as GPUI does the line of a whole text, which it then
/// also keeps for the next frame as the same.
fn shape(
    text: &LongText,
    line: &Range<usize>,
    runs: &[TextRun],
    measure: &Measure,
    window: &Window,
) -> Option<WrappedLine> {
    let shown = SharedString::from(text.text[line.clone()].to_owned());
    let (size, wrap) = (measure.font_size, measure.wrap_width);
    let lines = window
        .text_system()
        .shape_text(shown, size, runs, wrap, None);
    // GPUI's own text shows nothing either when this fails.
    lines.ok()?.pop()
}

/// The rows of `text`, which are counted once for each width and font.
fn rows(
    text: &LongText,
    styles: Option<&Styles>,
    style: &TextStyle,
    measure: &Measure,
    window: &Window,
    cx: &App,
) -> Rc<Rows> {
    let mut known = text.known.rows.borrow_mut();
    if let Some(at) = known.iter().position(|(known, _)| known == measure) {
        // The one asked for last is the last to go.
        known.swap(0, at);
        return known[0].1.clone();
    }
    drop(known);
    let lines = text.lines();
    let mut widest = Widest::default();
    let mut wrapped = vec![1; lines.len()];
    let mut width = px(0.);
    // The widest line may be one that is gone, so that is found anew.
    let before = (text.known.before.as_ref())
        .filter(|_| measure.wrap_width.is_some())
        .and_then(|(count, rows)| {
            let (_, rows) = rows.iter().find(|(known, _)| known == measure)?;
            Some((*count, rows))
        });
    let known = before.map_or(0, |(count, rows)| {
        for (line, wrapped) in wrapped[..count].iter_mut().enumerate() {
            *wrapped = rows.of(line);
        }
        count
    });
    for (line, rows) in lines.iter().zip(&mut wrapped).skip(known) {
        let runs = runs(line, styles, style, cx);
        let bytes = &text.text.as_bytes()[line.clone()];
        if (measure.wrap_width)
            .is_some_and(|wrap| widest.bound(bytes, &runs, measure.font_size, window) <= wrap)
        {
            continue;
        }
        if let Some(line) = shape(text, line, &runs, measure, window) {
            *rows += line.wrap_boundaries().len();
            width = width.max(line.width());
        }
    }
    let rows = Rc::new(Rows {
        wrapped: (wrapped.iter().any(|rows| *rows > 1)).then(|| wrapped.into()),
        width: width.ceil(),
    });
    let mut known = text.known.rows.borrow_mut();
    known.truncate(MEASURES - 1);
    known.push_front((measure.clone(), rows.clone()));
    rows
}

/// The characters whose widths a font tells without shaping them.
const PLAIN: RangeInclusive<u8> = b' '..=b'~';

/// The widest of the [`PLAIN`] characters of each font a text has.
#[derive(Default)]
struct Widest(Vec<(Font, Pixels)>);

impl Widest {
    /// A width that a line of these `bytes` surely fits in, or [`Pixels::MAX`]
    /// for one that has to be shaped to tell.
    fn bound(
        &mut self,
        bytes: &[u8],
        runs: &[TextRun],
        font_size: Pixels,
        window: &Window,
    ) -> Pixels {
        if !bytes.iter().all(|byte| PLAIN.contains(byte)) {
            return Pixels::MAX;
        }
        let widest = (runs.iter()).fold(px(0.), |widest, run| {
            widest.max(self.of(&run.font, font_size, window))
        });
        // One more, for a font that moves some letters apart.
        widest * (bytes.len() + 1) as f32
    }

    fn of(&mut self, font: &Font, font_size: Pixels, window: &Window) -> Pixels {
        if let Some((_, widest)) = self.0.iter().find(|(known, _)| known == font) {
            return *widest;
        }
        let system = window.text_system();
        let id = system.resolve_font(font);
        let widest = PLAIN
            .map(|byte| system.advance(id, font_size, byte.into()))
            // A character the font lacks comes from another one.
            .try_fold(px(0.), |widest, advance| {
                advance.map(|advance| widest.max(advance.width))
            })
            .unwrap_or(Pixels::MAX);
        self.0.push((font.clone(), widest));
        widest
    }
}

impl Element for LongTextView {
    type RequestLayoutState = ();
    /// The lines to paint, and where each starts.
    type PrepaintState = Vec<(Point<Pixels>, WrappedLine)>;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        _: &mut App,
    ) -> (LayoutId, ()) {
        let style = window.text_style();
        let font_size = style.font_size.to_pixels(window.rem_size());
        let line_height = style
            .line_height
            .to_pixels(font_size.into(), window.rem_size());
        let line_height = window.pixel_snap(line_height);
        let blocks = self.blocks.then(|| window.scale_factor());
        let (text, styles, layout) = (self.text.clone(), self.styles.clone(), self.layout.clone());
        let id = window.request_measured_layout(Style::default(), {
            move |known, available, window, cx| {
                let wrap_width = (style.white_space == WhiteSpace::Normal)
                    .then_some(known.width.or(match available.width {
                        AvailableSpace::Definite(width) => Some(width),
                        _ => None,
                    }))
                    .flatten();
                // The width the text was given stays when it is then asked for
                // one of its own, as in GPUI's text.
                if wrap_width.is_none()
                    && let Some(laid_out) = &*layout.borrow()
                {
                    return laid_out.size(text.lines().len());
                }
                let measure = Measure {
                    font: style.font(),
                    font_size,
                    wrap_width,
                };
                let rows = rows(&text, styles.as_ref(), &style, &measure, window, cx);
                let laid_out = Layout {
                    measure,
                    rows,
                    line_height,
                    style: style.clone(),
                    blocks,
                };
                let size = laid_out.size(text.lines().len());
                layout.replace(Some(laid_out));
                size
            }
        });
        (id, ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let layout = self.layout.borrow();
        let Some(layout) = &*layout else {
            return Vec::new();
        };
        // The lines next to the view too, for letters that reach out of theirs.
        let view = window.content_mask().bounds;
        let margin = layout.line_height;
        let (above, below) = (view.top() - margin, view.bottom() + margin);
        let lines = self.text.lines();
        (layout.places(lines.len(), bounds.top()))
            .skip_while(|(_, place)| place.end < above)
            .take_while(|(_, place)| place.start < below)
            .filter_map(|(line, place)| {
                let line = &lines[line];
                let runs = runs(line, self.styles.as_ref(), &layout.style, cx);
                let shaped = shape(&self.text, line, &runs, &layout.measure, window)?;
                Some((point(bounds.left(), place.start), shaped))
            })
            .collect()
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        lines: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let Some(line_height) = self
            .layout
            .borrow()
            .as_ref()
            .map(|layout| layout.line_height)
        else {
            return;
        };
        let align = window.text_style().text_align;
        for (at, line) in lines {
            // It only fails for a glyph that could not be drawn, and the rest
            // of the text shows without it.
            let _ = line.paint_background(*at, line_height, align, Some(bounds), window, cx);
            let _ = line.paint(*at, line_height, align, Some(bounds), window, cx);
        }
    }
}
