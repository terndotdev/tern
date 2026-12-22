//! The apps the Mac app tab launches: the ones launched lately, kept between
//! launches, and keeping one light while macOS is dark.
//!
//! The recent apps are tern's own, like its settings, so they live in
//! `recent-mac-apps.json` in tern's folder.

use std::path::{Path, PathBuf};

use tern_core::dirs;

/// How many apps the picker remembers.
pub const RECENT_KEPT: usize = 8;

/// How long tern waits for a launched app to show a window before it says
/// the app showed none.
pub const LAUNCH_WAIT: std::time::Duration = std::time::Duration::from_secs(20);

/// The apps launched lately, the latest first.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RecentApps(Vec<PathBuf>);

fn path() -> Option<PathBuf> {
    Some(dirs::data()?.join("recent-mac-apps.json"))
}

impl RecentApps {
    /// The apps saved at the last launch.
    pub fn load() -> Self {
        let read = || -> Option<Vec<PathBuf>> {
            serde_json::from_str(&std::fs::read_to_string(path()?).ok()?).ok()
        };
        Self::from_paths(read().unwrap_or_default())
    }

    /// The apps in `paths`, the latest first, without repeats, at most
    /// [`RECENT_KEPT`].
    pub fn from_paths(paths: Vec<PathBuf>) -> Self {
        let mut recent = Self::default();
        for path in paths.into_iter().rev() {
            recent.push(path);
        }
        recent
    }

    pub fn list(&self) -> &[PathBuf] {
        &self.0
    }

    /// Puts `app` first, as just launched.
    fn push(&mut self, app: PathBuf) {
        self.0.retain(|kept| kept != &app);
        self.0.insert(0, app);
        self.0.truncate(RECENT_KEPT);
    }

    /// Remembers `app` as just launched, and saves the list for the next
    /// launch of tern.
    pub fn launched(&mut self, app: PathBuf) {
        self.push(app);
        self.save();
    }

    /// Forgets an app, as one that was deleted.
    pub fn forget(&mut self, app: &Path) {
        self.0.retain(|kept| kept != app);
        self.save();
    }

    fn save(&self) {
        let save = || -> std::io::Result<()> {
            let path = path().ok_or_else(|| std::io::Error::other(dirs::UNKNOWN))?;
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir)?;
            }
            std::fs::write(path, serde_json::to_string(&self.0)?)
        };
        // A list that cannot be saved still holds until tern quits.
        let _ = save();
    }
}

/// Whether `path` is an app bundle tern can launch.
pub fn is_app(path: &Path) -> bool {
    path.extension().is_some_and(|extension| extension == "app")
}

/// An app's name, from its bundle's name.
pub fn app_name(path: &Path) -> String {
    path.file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// What the rail's appearance button does for the mirrored app.
///
/// macOS lets one app stay light while the system is dark: the app's own
/// defaults domain sets `NSRequiresAquaSystemAppearance`, as an app opts out
/// of dark mode, and the app reads it as it launches. There is no
/// counterpart that keeps one app dark while the system is light, and the
/// same keys passed as launch arguments are not read, so a dark app in a
/// light system is out of reach.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppearanceChange {
    /// Keep the app light, and launch it again.
    KeepLight,
    /// Follow the system again, and launch the app again.
    FollowSystem,
}

/// The defaults key that keeps an app light.
pub const KEEP_LIGHT_KEY: &str = "NSRequiresAquaSystemAppearance";

/// What the appearance button offers, with `system_dark` whether macOS is
/// dark and `kept_light` whether the app's defaults keep it light. `None`
/// when nothing can change: macOS is light and the app follows it.
pub fn appearance_change(system_dark: bool, kept_light: bool) -> Option<AppearanceChange> {
    match (kept_light, system_dark) {
        (true, _) => Some(AppearanceChange::FollowSystem),
        (false, true) => Some(AppearanceChange::KeepLight),
        (false, false) => None,
    }
}

/// The `defaults` arguments that make `change` for the app with
/// `bundle_id`.
pub fn appearance_defaults(bundle_id: &str, change: AppearanceChange) -> Vec<String> {
    let arguments: &[&str] = match change {
        AppearanceChange::KeepLight => &["write", bundle_id, KEEP_LIGHT_KEY, "-bool", "YES"],
        AppearanceChange::FollowSystem => &["delete", bundle_id, KEEP_LIGHT_KEY],
    };
    arguments
        .iter()
        .map(|argument| argument.to_string())
        .collect()
}

/// Whether `defaults read <bundle_id> NSRequiresAquaSystemAppearance`
/// printed a value that keeps the app light.
pub fn keeps_light(read: &str) -> bool {
    matches!(read.trim(), "1" | "YES" | "yes" | "true")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app(name: &str) -> PathBuf {
        PathBuf::from(format!("/Applications/{name}.app"))
    }

    #[test]
    fn a_launched_app_goes_first_once() {
        let mut recent = RecentApps::from_paths(vec![app("TextEdit"), app("Calculator")]);
        recent.push(app("Calculator"));
        assert_eq!(recent.list(), [app("Calculator"), app("TextEdit")]);
        recent.push(app("Notes"));
        assert_eq!(recent.list()[0], app("Notes"));
    }

    #[test]
    fn the_list_keeps_the_latest_few() {
        let names: Vec<PathBuf> = (0..12).map(|index| app(&format!("App {index}"))).collect();
        let mut recent = RecentApps::default();
        for name in &names {
            recent.push(name.clone());
        }
        assert_eq!(recent.list().len(), RECENT_KEPT);
        assert_eq!(recent.list()[0], app("App 11"));
        assert!(!recent.list().contains(&app("App 3")));
        // A saved list with repeats loads in its own order, once each.
        let loaded = RecentApps::from_paths(vec![app("A"), app("B"), app("A")]);
        assert_eq!(loaded.list(), [app("A"), app("B")]);
    }

    #[test]
    fn an_app_is_named_by_its_bundle() {
        assert!(is_app(&app("TextEdit")));
        assert!(!is_app(Path::new("/Applications/Utilities")));
        assert_eq!(app_name(&app("Sample App")), "Sample App");
    }

    #[test]
    fn an_app_can_be_kept_light_only_while_macos_is_dark() {
        assert_eq!(
            appearance_change(true, false),
            Some(AppearanceChange::KeepLight)
        );
        // An app kept light goes back to following macOS, whatever macOS is.
        assert_eq!(
            appearance_change(true, true),
            Some(AppearanceChange::FollowSystem)
        );
        assert_eq!(
            appearance_change(false, true),
            Some(AppearanceChange::FollowSystem)
        );
        assert_eq!(appearance_change(false, false), None);
    }

    #[test]
    fn the_change_goes_to_the_apps_own_defaults() {
        assert_eq!(
            appearance_defaults("dev.tern.sample", AppearanceChange::KeepLight),
            [
                "write",
                "dev.tern.sample",
                "NSRequiresAquaSystemAppearance",
                "-bool",
                "YES"
            ]
        );
        assert_eq!(
            appearance_defaults("dev.tern.sample", AppearanceChange::FollowSystem),
            [
                "delete",
                "dev.tern.sample",
                "NSRequiresAquaSystemAppearance"
            ]
        );
        assert!(keeps_light("1\n"));
        assert!(!keeps_light("0\n"));
        assert!(!keeps_light(""));
    }
}
