//! The text in a diagram: the font it is drawn in, and the room it takes.
//!
//! The renderer lays a diagram out without a font, by counting letters, and
//! gives each the width of an average Latin one. A Hangul syllable, a kanji or
//! an emoji is about as wide as the text is high, so a box or a gap in a line
//! came out narrower than such a label. A diagram with none of those keeps the
//! renderer's own layout.

use selkie::diagrams::DiagramType;
use selkie::layout::{CharacterSizeEstimator, NodeShape, NodeSizeConfig, SizeEstimator};
use unicode_width::UnicodeWidthChar;

/// The fonts for a diagram with Hangul: the sans serif faces that come with
/// macOS and Windows, then those Linux distributions install.
///
/// The SVG renderer draws a text in the first family that is installed, so one
/// with the letters has to lead. A letter that face lacks it takes from the
/// first of all fonts that has it, on Windows the serif Batang for Korean. It
/// tells upper from lower case in these names.
const KOREAN: &str = "Apple SD Gothic Neo, Malgun Gothic, Noto Sans CJK KR, Noto Sans KR, \
                      NanumGothic, sans-serif";

/// As [`KOREAN`], for a diagram with kana, which tell Japanese from Chinese.
const JAPANESE: &str = "Hiragino Sans, Yu Gothic UI, Noto Sans CJK JP, Noto Sans JP, sans-serif";

/// As [`KOREAN`], for a diagram with Chinese characters alone.
const CHINESE: &str = "PingFang SC, Hiragino Sans GB, Microsoft YaHei UI, Noto Sans CJK SC, \
                       Noto Sans SC, sans-serif";

/// How wide the renderer takes a letter to be, in the font's size.
const LETTER: f64 = 0.6;

/// How wide a wide letter is, in the font's size. The fonts draw Hangul at
/// 0.87 to 1, and Chinese and Japanese at 1.
const WIDE_LETTER: f64 = 1.;

/// Stands behind a wide letter while the renderer reads and lays out a
/// diagram, so that it counts for more than one ([`spaced`]). A control
/// character, which no diagram holds: an SVG may not have one.
pub(super) const SPACER: char = '\u{1}';

/// The fonts to draw the diagram `source` in, or `None` for the renderer's own.
pub(super) fn fonts(source: &str) -> Option<&'static str> {
    let has = |kind: fn(char) -> bool| source.chars().any(kind);
    if has(is_hangul) {
        Some(KOREAN)
    } else if has(is_kana) {
        Some(JAPANESE)
    } else if has(is_han) {
        Some(CHINESE)
    } else {
        None
    }
}

fn is_hangul(letter: char) -> bool {
    matches!(
        letter,
        '\u{1100}'..='\u{11ff}'     // Jamo, as decomposed Korean has them
        | '\u{3130}'..='\u{318f}'   // Jamo on their own, such as ㅋ
        | '\u{a960}'..='\u{a97f}'
        | '\u{ac00}'..='\u{d7ff}'   // Syllables
    )
}

fn is_kana(letter: char) -> bool {
    matches!(letter, '\u{3041}'..='\u{30ff}' | '\u{31f0}'..='\u{31ff}' | '\u{ff66}'..='\u{ff9f}')
}

fn is_han(letter: char) -> bool {
    matches!(letter, '\u{3400}'..='\u{4dbf}' | '\u{4e00}'..='\u{9fff}' | '\u{f900}'..='\u{faff}')
}

fn is_wide(letter: char) -> bool {
    letter.width() == Some(2)
}

pub(super) fn has_wide(text: &str) -> bool {
    text.chars().any(is_wide)
}

/// How many Latin letters, by the renderer's count, `line` is as wide as.
fn letters(line: &str) -> f64 {
    line.chars()
        .map(|letter| match letter.width() {
            Some(2) => WIDE_LETTER / LETTER,
            // It is drawn over the letter before it.
            Some(0) => 0.,
            _ => 1.,
        })
        .sum()
}

/// The room `line` takes at `font_size`.
pub(super) fn width(line: &str, font_size: f64) -> f64 {
    letters(line) * LETTER * font_size
}

/// Sizes the nodes of a flowchart with wide letters: as the renderer does, but
/// for those letters, and with no widest node. The renderer draws a label past
/// its widest node on one line all the same, over the node's sides.
pub(super) struct Sizes;

impl SizeEstimator for Sizes {
    fn estimate_text_size(&self, text: &str, font_size: f64) -> (f64, f64) {
        CharacterSizeEstimator::default().estimate_text_size(&stand_in(text), font_size)
    }

    fn estimate_node_size(
        &self,
        label: Option<&str>,
        shape: NodeShape,
        config: &NodeSizeConfig,
    ) -> (f64, f64) {
        let config = NodeSizeConfig {
            max_width: None,
            ..config.clone()
        };
        let label = label.map(stand_in);
        CharacterSizeEstimator::default().estimate_node_size(label.as_deref(), shape, &config)
    }
}

/// Latin text of as many lines as `text`, each as wide by the renderer's
/// count as the line it stands for.
fn stand_in(text: &str) -> String {
    let text = text
        .replace("<br />", "\n")
        .replace("<br/>", "\n")
        .replace("<br>", "\n");
    let lines: Vec<String> = text
        .lines()
        .map(|line| "x".repeat(letters(line).ceil() as usize))
        .collect();
    lines.join("\n")
}

/// `source` with [`SPACER`]s behind its wide letters, for the kinds of diagram
/// whose layout is the renderer's own and counts letters. The others leave
/// enough room, or a fixed one. [`unspaced`] takes them out of the drawing.
pub(super) fn spaced(kind: DiagramType, source: &str) -> Option<String> {
    // How many letters, as the kind counts them, a wide one is as wide as.
    let letters = match kind {
        // Drawn at 16 pixels, and counted as 9.
        DiagramType::Sequence => 16. / 9.,
        DiagramType::State | DiagramType::Git => WIDE_LETTER / LETTER,
        // A class's members are drawn at 16 pixels, and counted at 12.
        DiagramType::Class => 16. / (12. * LETTER),
        _ => return None,
    };
    has_wide(source).then(|| {
        let mut spaced = String::with_capacity(source.len() * 2);
        // Spacers still to come. Each run of wide letters starts over, so a
        // name gets the same ones wherever the diagram has it.
        let mut owed = 0.;
        for letter in source.chars() {
            spaced.push(letter);
            if is_wide(letter) {
                owed += letters - 1.;
                while owed > 0. {
                    spaced.push(SPACER);
                    owed -= 1.;
                }
            } else {
                owed = 0.;
            }
        }
        spaced
    })
}

pub(super) fn unspaced(svg: &str) -> String {
    svg.replace(SPACER, "")
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHAPES: [NodeShape; 5] = [
        NodeShape::Rectangle,
        NodeShape::Diamond,
        NodeShape::Circle,
        NodeShape::Stadium,
        NodeShape::Hexagon,
    ];

    // On Windows a Korean diagram was in Batang, and a Japanese one in Batang,
    // MS Gothic and Malgun Gothic by turns.
    #[test]
    fn a_diagram_is_in_a_font_with_its_letters_first() {
        let first = |source| fonts(source).and_then(|fonts| fonts.split(", ").next());
        let korean = Some("Apple SD Gothic Neo");
        assert_eq!(first("A[주문 접수] --> B[API]"), korean);
        assert_eq!(first("A[\u{1112}\u{1161}\u{11ab}]"), korean);
        assert_eq!(first("A[注文 접수 を]"), korean);
        assert_eq!(first("A[注文を受ける]"), Some("Hiragino Sans"));
        assert_eq!(first("A[接收订单]"), Some("PingFang SC"));
        assert_eq!(first("A[Résumé] --> B[Заказ 🚀]"), None);
        for fonts in [KOREAN, JAPANESE, CHINESE] {
            assert!(fonts.ends_with(", sans-serif"), "{fonts}");
        }
    }

    #[test]
    fn a_korean_label_gets_a_wider_box_than_a_latin_one_of_as_many_letters() {
        let config = NodeSizeConfig::default();
        for shape in SHAPES {
            let size = |label| Sizes.estimate_node_size(Some(label), shape, &config);
            assert!(size("재고 확인").0 > size("in it").0, "{shape:?}");
        }
        // Two lines are as wide as the longer one, and as high as two.
        let size = |text| Sizes.estimate_text_size(text, 16.);
        for lines in [
            "네<br>아니요",
            "네<br/>아니요",
            "네<br />아니요",
            "네\n아니요",
        ] {
            assert_eq!(size(lines).0, size("아니요").0);
            assert_eq!(size(lines).1, 2. * size("아니요").1);
        }
    }

    // Past 300 pixels the renderer drew the label over the sides of its box.
    #[test]
    fn a_long_label_stays_in_its_box() {
        let config = NodeSizeConfig::default();
        for label in [
            "결제 요청이 거절되었을 때 사용자에게 보여 줄 안내 메시지",
            "A label in Latin letters, in a diagram with Korean ones",
        ] {
            let size = Sizes.estimate_node_size(Some(label), NodeShape::Rectangle, &config);
            let room = width(label, config.font_size) + 2. * config.padding_horizontal;
            assert!(size.0 >= room - 0.01, "{label}: {} for {room}", size.0);
        }
    }

    #[test]
    fn a_short_latin_label_is_as_large_as_the_renderer_makes_it() {
        let config = NodeSizeConfig::default();
        for label in [None, Some(""), Some("Order"), Some("a<br>bc")] {
            for shape in SHAPES {
                assert_eq!(
                    Sizes.estimate_node_size(label, shape, &config),
                    CharacterSizeEstimator::default().estimate_node_size(label, shape, &config),
                    "{label:?} in {shape:?}"
                );
            }
        }
    }

    #[test]
    fn a_name_is_spaced_the_same_wherever_it_is() {
        let source = "class 주문관리 {\n}\n주문관리 --> a주문관리 : 주문";
        let Some(spaced) = spaced(DiagramType::Class, source) else {
            panic!("a class diagram counts letters");
        };
        let Some(name) = spaced.split(' ').nth(1) else {
            panic!("the class has a name");
        };
        assert_eq!(spaced.matches(name).count(), 3, "{spaced:?}");
        // Four letters drawn at 16 pixels and counted at 7.2.
        assert_eq!(name.chars().count(), 9);
        assert_eq!(unspaced(&spaced), source);
    }

    #[test]
    fn only_a_layout_that_counts_letters_is_spaced() {
        assert_eq!(super::spaced(DiagramType::Sequence, "A->>B: hi"), None);
        assert_eq!(super::spaced(DiagramType::Flowchart, "A[주문]"), None);
        assert_eq!(super::spaced(DiagramType::Pie, "\"주문\" : 1"), None);
    }
}
