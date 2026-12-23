//! How tern tells the user: a notification, a sound, both or neither.
//!
//! Ported from `NotificationMode` in `upstream/packages/contracts/src/settings.ts`
//! and `upstream/apps/web/src/threadNotifications.ts`.

use crate::AlertKind;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum NotificationMode {
    /// Upstream's default.
    #[default]
    Off,
    Notifications,
    Sound,
    NotificationsAndSound,
}

impl NotificationMode {
    pub const ALL: [Self; 4] = [
        Self::Off,
        Self::Notifications,
        Self::Sound,
        Self::NotificationsAndSound,
    ];

    /// Whether the mode plays a sound.
    pub fn has_sound(self) -> bool {
        matches!(self, Self::Sound | Self::NotificationsAndSound)
    }

    /// Whether the mode shows a macOS notification.
    pub fn has_notifications(self) -> bool {
        matches!(self, Self::Notifications | Self::NotificationsAndSound)
    }

    /// The mode with notifications turned on or off, its sound as it was:
    /// what the menu's toggle does.
    pub fn with_notifications(self, on: bool) -> Self {
        match (on, self.has_sound()) {
            (true, true) => Self::NotificationsAndSound,
            (true, false) => Self::Notifications,
            (false, true) => Self::Sound,
            (false, false) => Self::Off,
        }
    }

    /// The name settings keep it by, as upstream's.
    pub fn key(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Notifications => "notifications",
            Self::Sound => "sound",
            Self::NotificationsAndSound => "notifications-and-sound",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|mode| mode.key() == key)
    }

    /// The mode a settings file written before tern had modes means by its
    /// on or off switch for notifications.
    pub fn from_switch(on: bool) -> Self {
        if on { Self::Notifications } else { Self::Off }
    }
}

/// Which of the two sounds an alert plays.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Sound {
    /// A run finished.
    Completion,
    /// The thread or the workflow run needs the user, or stopped on a failure
    /// or a limit.
    Input,
}

impl Sound {
    pub fn of(kind: AlertKind) -> Self {
        match kind {
            AlertKind::Completed => Self::Completion,
            AlertKind::Approval
            | AlertKind::Input
            | AlertKind::Limited
            | AlertKind::Failed
            | AlertKind::WorkflowQuestion
            | AlertKind::WorkflowPaused => Self::Input,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_menu_toggle_keeps_the_sound() {
        use NotificationMode::*;
        assert_eq!(Off.with_notifications(true), Notifications);
        assert_eq!(Notifications.with_notifications(false), Off);
        assert_eq!(Sound.with_notifications(true), NotificationsAndSound);
        assert_eq!(NotificationsAndSound.with_notifications(false), Sound);
    }

    #[test]
    fn an_older_switch_reads_as_notifications_without_sound() {
        assert_eq!(
            NotificationMode::from_switch(true),
            NotificationMode::Notifications
        );
        assert_eq!(NotificationMode::from_switch(false), NotificationMode::Off);
        for mode in NotificationMode::ALL {
            assert_eq!(NotificationMode::from_key(mode.key()), Some(mode));
        }
        assert_eq!(NotificationMode::from_key("loud"), None);
    }
}
