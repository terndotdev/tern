//! PlaySound stops the previous clip in this process. Serialize different
//! alerts on their workers so neither cuts off the other.

use std::sync::Mutex;
use windows::Win32::Media::Audio::{PlaySoundW, SND_MEMORY, SND_NODEFAULT, SND_SYNC};
use windows::core::PCWSTR;

pub(super) fn play(sound: super::Sound) -> bool {
    static PLAYER: Mutex<()> = Mutex::new(());
    let Ok(_playing) = PLAYER.lock() else {
        return false;
    };
    // SAFETY: SND_MEMORY makes the first argument a WAV image, not a
    // string. Both embedded files are complete PCM WAVs with static storage.
    // SND_SYNC keeps this worker busy until playback ends.
    #[allow(unsafe_code)]
    unsafe {
        PlaySoundW(
            PCWSTR(super::wave(sound).as_ptr().cast()),
            None,
            SND_MEMORY | SND_NODEFAULT | SND_SYNC,
        )
        .as_bool()
    }
}
