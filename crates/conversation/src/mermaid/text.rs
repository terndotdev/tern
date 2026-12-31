//! The text in a diagram: the font it is drawn in.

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

#[cfg(test)]
mod tests {
    use super::*;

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
}
