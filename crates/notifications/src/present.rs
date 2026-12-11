//! How an alert reaches the user: a sound, a macOS notification, both or
//! neither, from the notification mode and where the user is.
//!
//! Upstream plays the sound wherever the user is and shows a desktop
//! notification only while no window of the app has focus
//! (`ThreadNotificationCoordinator.tsx`), as tern does: any of its windows in
//! front keeps the notifications back ([`Focus::of`]). tern adds one rule of
//! its own: an alert about the thread the user is looking at in the active
//! main window says nothing, as they see it happen. The rules are in `docs/notifications.md`.

use crate::mode::NotificationMode;

/// Where the user is when an alert arrives, as it bears on that alert's
/// thread.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Focus {
    /// Another app is in front: no window of tern is.
    Away,
    /// tern is in front, showing something other than the thread: another
    /// thread or page in its main window, or another of its windows, such as
    /// a screen popped out into a window of its own or a sheet.
    Elsewhere,
    /// tern is in front, with its main window active and showing the thread.
    OnThread,
}

impl Focus {
    /// Where the user is, from whether tern is the frontmost app, whether
    /// its main window is the active window, and whether that window shows
    /// the alert's thread.
    ///
    /// Any window of tern in front counts as tern in front, so focus moving
    /// to another of its windows never reads as the user being away. The
    /// thread counts as seen only in the active main window: with another
    /// window in front, the main one may be covered or minimized.
    pub fn of(app_in_front: bool, main_window_active: bool, showing_thread: bool) -> Focus {
        if main_window_active && showing_thread {
            Focus::OnThread
        } else if app_in_front || main_window_active {
            Focus::Elsewhere
        } else {
            Focus::Away
        }
    }
}

/// What an alert does.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Presentation {
    pub sound: bool,
    /// A macOS notification, which also counts its thread on the Dock badge.
    pub banner: bool,
}

/// What an alert does in `mode`, for a thread the user muted or not, with
/// the user at `focus`.
pub fn presentation(mode: NotificationMode, muted: bool, focus: Focus) -> Presentation {
    if muted || focus == Focus::OnThread {
        return Presentation::default();
    }
    Presentation {
        sound: mode.has_sound(),
        banner: mode.has_notifications() && focus == Focus::Away,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn another_window_of_tern_in_front_is_not_away() {
        // A popped-out screen or a sheet in front, over the thread or not.
        for showing_thread in [false, true] {
            assert_eq!(Focus::of(true, false, showing_thread), Focus::Elsewhere);
        }
        assert_eq!(Focus::of(true, true, false), Focus::Elsewhere);
    }

    #[test]
    fn only_the_active_main_window_showing_the_thread_is_on_it() {
        assert_eq!(Focus::of(true, true, true), Focus::OnThread);
        // The main window active counts even before the app says so.
        assert_eq!(Focus::of(false, true, true), Focus::OnThread);
        assert_eq!(Focus::of(false, true, false), Focus::Elsewhere);
    }

    #[test]
    fn away_only_while_another_app_is_in_front() {
        for showing_thread in [false, true] {
            assert_eq!(Focus::of(false, false, showing_thread), Focus::Away);
        }
    }

    #[test]
    fn no_banner_while_any_window_of_tern_is_in_front() {
        for main_window_active in [false, true] {
            for showing_thread in [false, true] {
                let focus = Focus::of(true, main_window_active, showing_thread);
                for mode in NotificationMode::ALL {
                    assert!(!presentation(mode, false, focus).banner);
                }
            }
        }
    }

    #[test]
    fn the_thread_on_screen_in_the_active_window_stays_quiet() {
        for mode in NotificationMode::ALL {
            assert_eq!(
                presentation(mode, false, Focus::OnThread),
                Presentation::default()
            );
        }
    }

    #[test]
    fn another_thread_still_sounds_while_tern_is_in_front_without_a_banner() {
        assert_eq!(
            presentation(
                NotificationMode::NotificationsAndSound,
                false,
                Focus::Elsewhere
            ),
            Presentation {
                sound: true,
                banner: false,
            }
        );
        assert_eq!(
            presentation(NotificationMode::Notifications, false, Focus::Elsewhere),
            Presentation::default()
        );
    }

    #[test]
    fn away_from_tern_the_mode_decides() {
        let away = |mode| presentation(mode, false, Focus::Away);
        assert_eq!(away(NotificationMode::Off), Presentation::default());
        assert_eq!(
            away(NotificationMode::Notifications),
            Presentation {
                sound: false,
                banner: true,
            }
        );
        assert_eq!(
            away(NotificationMode::Sound),
            Presentation {
                sound: true,
                banner: false,
            }
        );
        assert_eq!(
            away(NotificationMode::NotificationsAndSound),
            Presentation {
                sound: true,
                banner: true,
            }
        );
    }

    #[test]
    fn a_muted_thread_says_nothing_anywhere() {
        for focus in [Focus::Away, Focus::Elsewhere, Focus::OnThread] {
            assert_eq!(
                presentation(NotificationMode::NotificationsAndSound, true, focus),
                Presentation::default()
            );
        }
    }
}
