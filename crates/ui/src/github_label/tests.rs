use gpui_kit::{Hsla, Rgba};

use super::{colors, parse_hex, perceived_lightness};

fn rgb(hex: &str) -> Rgba {
    parse_hex(hex).expect("a color")
}

/// Whether `color` is black or white.
fn grey(color: Hsla, lightness: f32) -> bool {
    color.s == 0. && (color.l - lightness).abs() < 1e-6 && color.a == 1.
}

#[test]
fn reads_six_hex_digits_with_or_without_a_hash() {
    let color = rgb("d73a4a");
    assert_eq!(
        (color.r, color.g, color.b, color.a),
        (215. / 255., 58. / 255., 74. / 255., 1.)
    );
    assert_eq!(parse_hex("#D73A4A"), Some(color));
    assert_eq!(parse_hex("  d73a4a\n"), Some(color));
}

#[test]
fn anything_else_is_no_color() {
    for hex in [
        "", "#", "fff", "#fff", "d73a4", "d73a4a0", "d73a4aff", "red", "gggggg", "+d73a4",
        "d7 3a4", "ｄ73a4a", "##d73a4a",
    ] {
        assert_eq!(parse_hex(hex), None, "{hex:?}");
    }
}

#[test]
fn weighs_lightness_as_github_does() {
    assert_eq!(perceived_lightness(rgb("000000")), 0.);
    assert!((perceived_lightness(rgb("ffffff")) - 1.).abs() < 1e-6);
    // Green counts most, blue least.
    assert!(perceived_lightness(rgb("00ff00")) > perceived_lightness(rgb("ff0000")));
    assert!(perceived_lightness(rgb("ff0000")) > perceived_lightness(rgb("0000ff")));
}

#[test]
fn in_light_a_dark_label_takes_white_text_and_a_light_one_black() {
    // bug, server, a deep navy: white.
    for hex in ["d73a4a", "5319e7", "1d2b5c", "0e8a16"] {
        let colors = colors(rgb(hex), false);
        assert!(grey(colors.foreground, 1.), "{hex}");
        assert_eq!(colors.background, Hsla::from(rgb(hex)), "{hex}");
    }
    // A bright yellow, enhancement's cyan, a pale green: black.
    for hex in ["fbca04", "a2eeef", "c2e0c6", "ffffff"] {
        assert!(grey(colors(rgb(hex), false).foreground, 0.), "{hex}");
    }
}

#[test]
fn in_light_the_border_shows_only_on_a_label_as_light_as_the_page() {
    for hex in ["d73a4a", "fbca04", "a2eeef", "ededed"] {
        assert_eq!(colors(rgb(hex), false).border.a, 0., "{hex}");
    }
    let white = colors(rgb("ffffff"), false).border;
    assert_eq!(white.a, 1.);
    assert!((white.l - 0.75).abs() < 1e-6);
}

#[test]
fn in_dark_the_label_is_faint_behind_its_name_and_border() {
    let colors = colors(rgb("fbca04"), true);
    assert!((colors.background.a - 0.18).abs() < 1e-6);
    assert!((colors.border.a - 0.3).abs() < 1e-6);
    // A light label keeps its own color as its name's.
    let yellow = Hsla::from(rgb("fbca04"));
    assert!((colors.foreground.l - yellow.l).abs() < 1e-6);
    assert_eq!(colors.foreground.a, 1.);
}

#[test]
fn in_dark_a_dark_label_is_lifted_until_it_reads() {
    for hex in ["1d2b5c", "5319e7", "d73a4a", "000000"] {
        let color = rgb(hex);
        let lift = 0.6 - perceived_lightness(color);
        assert!(lift > 0., "{hex}");
        let foreground = colors(color, true).foreground;
        let own = Hsla::from(color);
        assert!(
            (foreground.l - (own.l + lift).min(1.)).abs() < 1e-5,
            "{hex}"
        );
        assert!((foreground.h - own.h).abs() < 1e-6, "{hex}");
        assert!(foreground.l > own.l, "{hex}");
    }
    // The darker the label, the more it is lifted.
    let navy = colors(rgb("1d2b5c"), true).foreground.l - Hsla::from(rgb("1d2b5c")).l;
    let red = colors(rgb("d73a4a"), true).foreground.l - Hsla::from(rgb("d73a4a")).l;
    assert!(navy > red);
}
