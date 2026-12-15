use std::sync::Arc;

use gpui_kit::{Image, ImageFormat, SharedString};

use super::{AT_ONCE, Pictures, State, format, initial, readable};

fn url(n: usize) -> SharedString {
    format!("https://avatars.githubusercontent.com/u/{n}?v=4").into()
}

fn image() -> Arc<Image> {
    Arc::new(Image::from_bytes(
        ImageFormat::Png,
        b"\x89PNG\r\n\x1a\n".to_vec(),
    ))
}

#[test]
fn the_initial_is_the_first_letter_in_upper_case() {
    assert_eq!(initial("octocat"), "O");
    assert_eq!(initial("ghost"), "G");
    assert_eq!(initial("ßeta"), "SS");
    assert_eq!(initial("한글"), "한");
    assert_eq!(initial(""), "");
}

#[test]
fn only_https_addresses_with_a_host_are_read() {
    assert!(readable("https://avatars.githubusercontent.com/u/1?v=4"));
    assert!(readable("HTTPS://github.example.com/avatars/u/1"));
    for url in [
        "http://avatars.githubusercontent.com/u/1",
        "https://",
        "https:///u/1",
        "https://?s=40",
        "file:///etc/passwd",
        "data:image/png;base64,AAAA",
        "avatars.githubusercontent.com/u/1",
        "",
        "https:/x",
    ] {
        assert!(!readable(url), "{url} was readable");
    }
}

#[test]
fn only_raster_pictures_are_shown() {
    assert_eq!(format(b"\x89PNG\r\n\x1a\nrest"), Some(ImageFormat::Png));
    assert_eq!(format(&[0xFF, 0xD8, 0xFF, 0xE0]), Some(ImageFormat::Jpeg));
    assert_eq!(format(b"GIF89a..."), Some(ImageFormat::Gif));
    assert_eq!(format(b"RIFF\0\0\0\0WEBPVP8 "), Some(ImageFormat::Webp));
    assert_eq!(format(b"RIFF\0\0\0\0WAVE"), None);
    assert_eq!(format(b"<svg xmlns=\"http://www.w3.org/2000/svg\"/>"), None);
    assert_eq!(format(b"<!DOCTYPE html>"), None);
    assert_eq!(format(b""), None);
}

#[test]
fn each_address_is_read_once() {
    let mut pictures = Pictures::default();
    let first = url(1);
    assert!(pictures.want(&first).is_none());
    assert!(pictures.want(&first).is_none());
    assert_eq!(pictures.next_batch(), vec![first.clone()]);
    // Asked again while it is out, it is not started again.
    assert!(pictures.want(&first).is_none());
    assert!(pictures.next_batch().is_empty());

    pictures.finish(&first, Some(image()));
    assert!(pictures.want(&first).is_some());
    assert!(pictures.next_batch().is_empty());
}

#[test]
fn a_failed_picture_is_not_tried_again() {
    let mut pictures = Pictures::default();
    let failing = url(1);
    pictures.want(&failing);
    pictures.next_batch();
    pictures.finish(&failing, None);
    assert!(pictures.want(&failing).is_none());
    assert!(pictures.next_batch().is_empty());
    assert!(matches!(pictures.states[&failing], State::Failed));
}

#[test]
fn an_address_that_may_not_be_read_fails_without_a_request() {
    let mut pictures = Pictures::default();
    let plain: SharedString = "http://avatars.githubusercontent.com/u/1".into();
    assert!(pictures.want(&plain).is_none());
    assert!(pictures.next_batch().is_empty());
    assert!(matches!(pictures.states[&plain], State::Failed));
}

#[test]
fn a_few_are_read_at_once_and_the_rest_wait_their_turn() {
    let mut pictures = Pictures::default();
    let urls: Vec<_> = (0..AT_ONCE + 2).map(url).collect();
    for url in &urls {
        pictures.want(url);
    }
    let first = pictures.next_batch();
    assert_eq!(first, urls[..AT_ONCE]);
    assert!(pictures.next_batch().is_empty());

    pictures.finish(&urls[0], None);
    assert_eq!(pictures.next_batch(), vec![urls[AT_ONCE].clone()]);
    pictures.finish(&urls[1], Some(image()));
    assert_eq!(pictures.next_batch(), vec![urls[AT_ONCE + 1].clone()]);
    assert!(pictures.next_batch().is_empty());
}
