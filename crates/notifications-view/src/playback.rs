//! Play the same clips as NSSound without blocking GPUI or banner delivery.

use std::collections::HashSet;
use std::io;

use gpui_kit::{App, Global};
use tern_notifications::mode::Sound;
use tokio::sync::oneshot;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
use linux as platform;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows as platform;

#[derive(Default)]
struct Playback {
    playing: HashSet<Sound>,
    failed: bool,
}

impl Global for Playback {}

pub(super) fn available(cx: &App) -> bool {
    !cx.try_global::<Playback>()
        .is_some_and(|state| state.failed)
}

fn wave(sound: Sound) -> &'static [u8] {
    match sound {
        Sound::Completion => include_bytes!("../assets/notification-completion.wav"),
        Sound::Input => include_bytes!("../assets/notification-input.wav"),
    }
}

pub(super) fn play(sound: Sound, cx: &mut App) {
    start(sound, cx, || {
        let (done, result) = oneshot::channel();
        std::thread::Builder::new()
            .name("tern-notification-sound".into())
            .spawn(move || {
                let _ = done.send(platform::play(sound));
            })?;
        Ok(result)
    });
}

fn start(sound: Sound, cx: &mut App, launch: impl FnOnce() -> io::Result<oneshot::Receiver<bool>>) {
    // Match NSSound: a burst of the same alert plays once. At most the two
    // distinct clips can have a worker at the same time.
    if !cx.default_global::<Playback>().playing.insert(sound) {
        return;
    }
    let Ok(result) = launch() else {
        finished(sound, false, cx);
        return;
    };
    cx.spawn(async move |cx| {
        let played = result.await.unwrap_or(false);
        cx.update(|cx| finished(sound, played, cx));
    })
    .detach();
}

fn finished(sound: Sound, played: bool, cx: &mut App) {
    let state = cx.default_global::<Playback>();
    state.playing.remove(&sound);
    // Show the existing unavailable label until playback succeeds again.
    // A failure never disables the next attempt.
    let failed = !played;
    if state.failed != failed {
        state.failed = failed;
        cx.refresh_windows();
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::TestAppContext;

    use super::*;

    #[test]
    fn both_clips_are_complete_pcm_wave_files() {
        for clip in [Sound::Completion, Sound::Input] {
            let bytes = wave(clip);
            assert_eq!(&bytes[..4], b"RIFF");
            assert_eq!(&bytes[8..16], b"WAVEfmt ");
            assert_eq!(&bytes[20..22], &1_u16.to_le_bytes());
            assert_eq!(&bytes[36..40], b"data");
            assert_eq!(&bytes[4..8], &((bytes.len() - 8) as u32).to_le_bytes());
            assert_eq!(&bytes[40..44], &((bytes.len() - 44) as u32).to_le_bytes());
        }
        assert_ne!(wave(Sound::Completion), wave(Sound::Input));
    }

    #[gpui_kit::test]
    fn a_burst_plays_once_and_the_next_alert_can_recover(cx: &mut TestAppContext) {
        let (done, result) = oneshot::channel();
        let mut starts = 0;
        cx.update(|cx| {
            assert!(available(cx));
            start(Sound::Input, cx, || {
                starts += 1;
                Ok(result)
            });
            start(Sound::Input, cx, || {
                starts += 1;
                Err(io::Error::other("duplicate"))
            });
        });
        assert_eq!(starts, 1);
        done.send(false).unwrap();
        cx.run_until_parked();
        cx.update(|cx| {
            assert!(!available(cx));
            start(Sound::Input, cx, || {
                let (done, result) = oneshot::channel();
                done.send(true).unwrap();
                Ok(result)
            });
        });
        cx.run_until_parked();
        cx.update(|cx| assert!(available(cx)));
    }
}
