//! Where the update stands, and what its button does in each state, as
//! upstream's desktop updater shows it: check, download, then restart to
//! install.

use std::path::PathBuf;
use std::time::Duration;

use crate::fetch::{CheckError, DownloadError};
use crate::install::{InstallError, Unavailable};
use crate::release::{Release, Version};

/// How often tern looks for a new release while it runs, after the look at
/// launch.
pub const CHECK_INTERVAL: Duration = Duration::from_secs(6 * 60 * 60);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Phase {
    /// Not looked yet.
    Idle,
    Checking,
    UpToDate {
        latest: Version,
    },
    Available(Release),
    Downloading {
        release: Release,
        received: u64,
    },
    /// Downloaded and checked; installing restarts tern.
    Ready {
        release: Release,
        archive: PathBuf,
    },
    Installing {
        release: Release,
    },
    /// In place of the running app; tern opens it once it quits, which it
    /// asks to do, unless the person kept it open to save their edits.
    Installed {
        release: Release,
    },
    /// The result observed by the next launch, after the installer exited.
    Restarted(Result<Version, InstallError>),
    Failed(Failure),
    /// This copy of tern does not update itself.
    Unavailable(Unavailable),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Failure {
    Check(CheckError),
    Download {
        release: Release,
        error: DownloadError,
    },
    Install {
        release: Release,
        archive: PathBuf,
        error: InstallError,
    },
}

/// What the update button does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Check,
    Download,
    Install,
    /// Nothing while a step runs, once the update is in place, or when
    /// updating is not available.
    None,
}

impl Phase {
    pub fn action(&self) -> Action {
        match self {
            Self::Idle | Self::UpToDate { .. } | Self::Restarted(_) | Self::Failed(Failure::Check(_)) => Action::Check,
            Self::Available(_)
            | Self::Failed(Failure::Download { .. })
            // The archive on disk is not the release any more, so installing
            // it again would fail the same way.
            | Self::Failed(Failure::Install {
                error: InstallError::Changed,
                ..
            }) => Action::Download,
            // The new version is already in place: only opening it failed.
            Self::Failed(Failure::Install {
                error: InstallError::Relaunch(_),
                ..
            }) => Action::None,
            Self::Ready { .. } | Self::Failed(Failure::Install { .. }) => Action::Install,
            Self::Checking
            | Self::Downloading { .. }
            | Self::Installing { .. }
            | Self::Installed { .. }
            | Self::Unavailable(_) => Action::None,
        }
    }

    /// The release a download or an install is for.
    pub fn release(&self) -> Option<&Release> {
        match self {
            Self::Available(release)
            | Self::Downloading { release, .. }
            | Self::Ready { release, .. }
            | Self::Installing { release }
            | Self::Installed { release }
            | Self::Failed(Failure::Download { release, .. } | Failure::Install { release, .. }) => {
                Some(release)
            }
            _ => None,
        }
    }

    /// Also surface an installer failure after the original window closed.
    pub fn in_sidebar(&self) -> bool {
        self.release().is_some() || matches!(self, Self::Restarted(Err(_)))
    }

    /// Whether a timed check may replace this state. It may not while a
    /// release is on its way or waiting to be installed, so the person's
    /// download is never thrown away.
    pub fn may_check_again(&self) -> bool {
        matches!(
            self,
            Self::Idle
                | Self::Restarted(_)
                | Self::UpToDate { .. }
                | Self::Available(_)
                | Self::Failed(Failure::Check(_))
        )
    }

    /// The download's share received, from 0 to 1.
    pub fn progress(&self) -> Option<f32> {
        match self {
            Self::Downloading { release, received } if release.size > 0 => {
                Some((*received as f64 / release.size as f64).clamp(0.0, 1.0) as f32)
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fetch::FetchError;

    fn release() -> Release {
        Release {
            asset: crate::Asset::Mac,
            version: Version::parse("1.20261226.0").unwrap(),
            sha256: "a".repeat(64),
            size: 200,
        }
    }

    #[test]
    fn the_button_moves_from_check_to_download_to_install() {
        assert_eq!(Phase::Idle.action(), Action::Check);
        assert_eq!(Phase::Available(release()).action(), Action::Download);
        let ready = Phase::Ready {
            release: release(),
            archive: PathBuf::from("/tmp/tern.zip"),
        };
        assert_eq!(ready.action(), Action::Install);
        assert_eq!(Phase::Checking.action(), Action::None);
        assert_eq!(
            Phase::Unavailable(Unavailable::NotReleased).action(),
            Action::None
        );
    }

    #[test]
    fn a_failed_step_is_tried_again_from_where_it_failed() {
        let check = Phase::Failed(Failure::Check(CheckError::Fetch(FetchError::Unreachable(
            "offline".into(),
        ))));
        assert_eq!(check.action(), Action::Check);
        let download = Phase::Failed(Failure::Download {
            release: release(),
            error: DownloadError::Digest,
        });
        assert_eq!(download.action(), Action::Download);
        assert_eq!(download.release(), Some(&release()));
        for (error, action) in [
            (InstallError::Signature, Action::Install),
            (InstallError::Unchecked("stalled".into()), Action::Install),
            // Another install would read the same changed archive.
            (InstallError::Changed, Action::Download),
            // The new version is already in place.
            (InstallError::Relaunch("no shell".into()), Action::None),
        ] {
            let install = Phase::Failed(Failure::Install {
                release: release(),
                archive: PathBuf::from("/tmp/tern.zip"),
                error,
            });
            assert_eq!(install.action(), action);
        }
    }

    #[test]
    fn a_timed_check_never_drops_a_download() {
        assert!(Phase::Available(release()).may_check_again());
        assert!(
            !Phase::Downloading {
                release: release(),
                received: 1
            }
            .may_check_again()
        );
        assert!(
            !Phase::Ready {
                release: release(),
                archive: PathBuf::new()
            }
            .may_check_again()
        );
        assert!(!Phase::Unavailable(Unavailable::Platform).may_check_again());
    }

    #[test]
    fn the_sidebar_shows_only_a_release_to_get() {
        assert!(
            !Phase::UpToDate {
                latest: release().version
            }
            .in_sidebar()
        );
        assert!(!Phase::Checking.in_sidebar());
        assert!(Phase::Available(release()).in_sidebar());
    }

    #[test]
    fn progress_is_the_share_received() {
        let phase = Phase::Downloading {
            release: release(),
            received: 50,
        };
        assert_eq!(phase.progress(), Some(0.25));
        let over = Phase::Downloading {
            release: release(),
            received: 500,
        };
        assert_eq!(over.progress(), Some(1.0));
    }
}
