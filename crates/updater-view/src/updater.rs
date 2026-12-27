//! The in-app updater while tern runs (docs/release.md, "The update
//! archive"): it looks for a release at launch and every six hours after,
//! and downloads and installs one only when the person asks, from the
//! settings' version row or the sidebar's update button. Each step runs on
//! a background thread (`tern-updater`); this keeps where the update stands
//! and redraws the screens that show it.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use gpui_kit::component::WindowExt as _;
use gpui_kit::*;
use tern_updater::openpgp::{self, PublicKey};
use tern_updater::{
    Action, Asset, Check, Failure, Http, InstallError, Phase, Release, Unavailable, Version, Web,
};

use crate::{Asked, confirm_install};

#[cfg(any(test, feature = "testing"))]
pub mod testing;

/// Where the update stands, for every window.
pub struct Updater {
    phase: Phase,
    /// The bundle tern runs from, once it is known to update itself.
    installation: Option<(PathBuf, Asset)>,
    save: fn(&mut App),
    http: Arc<dyn Http>,
    /// The release whose callout the person answered, by closing it or by
    /// taking its step, here or in the settings. It stays away until tern
    /// quits, whatever a timed check finds again.
    answered: Option<Version>,
}

impl Global for Updater {}

/// A release that waits for the person's next step, as the callout over the
/// sidebar's button tells of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Offer {
    pub version: Version,
    /// Whether it is downloaded, so what is left is to restart.
    pub downloaded: bool,
}

/// What the settings and the sidebar show: not looked yet before
/// [`init`], as in a test's window.
pub fn phase(cx: &App) -> &Phase {
    static NOT_STARTED: Phase = Phase::Idle;
    cx.try_global::<Updater>()
        .map_or(&NOT_STARTED, |updater| &updater.phase)
}

/// What the callout over the sidebar's button tells of now: the release a
/// check found or a download left ready, until the person answers it.
pub fn offer(cx: &App) -> Option<Offer> {
    let updater = cx.try_global::<Updater>()?;
    let (release, downloaded) = match &updater.phase {
        Phase::Available(release) => (release, false),
        Phase::Ready { release, .. } => (release, true),
        _ => return None,
    };
    let version = release.version;
    (updater.answered != Some(version)).then_some(Offer {
        version,
        downloaded,
    })
}

/// Puts the callout away until a newer release is out. The sidebar's button
/// stays.
pub fn dismiss_offer(_: &mut Window, cx: &mut App) {
    if let Some(offer) = offer(cx) {
        answer(offer.version, cx);
    }
}

fn answer(version: Version, cx: &mut App) {
    cx.global_mut::<Updater>().answered = Some(version);
    cx.refresh_windows();
}

/// The version tern runs.
pub fn running() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// Sets up the updater: finds out whether this tern updates itself, then
/// looks for a release now and every [`tern_updater::CHECK_INTERVAL`].
/// `save` calls [`after_save`] once edits are accounted for, unless cancelled.
pub fn init(save: fn(&mut App), cx: &mut App) {
    if cx.has_global::<Updater>() {
        return;
    }
    let user_agent = format!("tern/{}", running());
    cx.set_global(Updater {
        phase: Phase::Idle,
        installation: None,
        save,
        http: Arc::new(Web::new(&user_agent)),
        answered: None,
    });
    cx.spawn(async move |cx| {
        // codesign reads the whole app to check its signature, so off the
        // main thread.
        let available = cx
            .background_executor()
            .spawn(async {
                let executable = std::env::current_exe().map_err(|_| Unavailable::NotBundled)?;
                let bundle = tern_updater::install::availability(&executable)?;
                let asset = tern_updater::install::asset(&bundle)?;
                let outcome = tern_updater::install::outcome(&bundle);
                Ok((bundle, asset, outcome))
            })
            .await;
        let available = cx.update(|cx| match available {
            Ok((bundle, asset, outcome)) => {
                cx.update_global::<Updater, _>(|updater, _| {
                    updater.installation = Some((bundle, asset))
                });
                if let Some(result) = outcome {
                    set(Phase::Restarted(result), cx);
                } else {
                    check(cx);
                }
                true
            }
            Err(why) => {
                set(Phase::Unavailable(why), cx);
                false
            }
        });
        if !available {
            return;
        }
        loop {
            cx.background_executor()
                .timer(tern_updater::CHECK_INTERVAL)
                .await;
            cx.update(|cx| {
                if phase(cx).may_check_again() {
                    check(cx);
                }
            });
        }
    })
    .detach();
}

fn set(phase: Phase, cx: &mut App) {
    cx.update_global::<Updater, _>(|updater, _| updater.phase = phase);
    cx.refresh_windows();
}

fn seconds_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|since| since.as_secs())
        .unwrap_or(0)
}

/// Takes the step the update button offers. Installing asks first, since
/// tern restarts.
pub fn act(window: &mut Window, cx: &mut App) {
    if !cx.has_global::<Updater>() {
        return;
    }
    let phase = phase(cx).clone();
    if let Some(release) = phase.release() {
        answer(release.version, cx);
    }
    match phase.action() {
        Action::Check => check(cx),
        Action::Download => {
            if let Some(release) = phase.release() {
                download(release.clone(), window.window_handle(), cx);
            }
        }
        Action::Install => ask_to_install(Asked::ByPerson, window, cx),
        Action::None => {}
    }
}

/// Asks whether to restart and install the release that is ready.
fn ask_to_install(asked: Asked, window: &mut Window, cx: &mut App) {
    let offered = phase(cx).clone();
    let Some(release) = offered.release() else {
        return;
    };
    if offered.action() != Action::Install {
        return;
    }
    let version = release.version.to_string();
    confirm_install(&version, asked, window, cx, move |_, cx| {
        // Cancelling the save prompt leaves the download ready for another try.
        if phase(cx) == &offered {
            (cx.global::<Updater>().save)(cx);
        }
    });
}

/// Called only after the app has dealt with pending edits. Starting a
/// package installer and requesting quit share one turn of the event loop.
pub fn after_save(saved: bool, cx: &mut App) {
    if matches!(phase(cx), Phase::Installed { .. }) {
        // The bundle has already been replaced. Its helper can wait for
        // the person to quit if edits made during installation did not save.
        if saved {
            cx.quit();
        }
        return;
    }
    let (Phase::Ready { release, archive }
    | Phase::Failed(Failure::Install {
        release, archive, ..
    })) = phase(cx).clone()
    else {
        return;
    };
    if phase(cx).action() != Action::Install {
        return;
    }
    let Some((bundle, asset)) = &cx.global::<Updater>().installation else {
        return;
    };
    let result = if !saved {
        Err(InstallError::Unsaved)
    } else if release.asset != *asset
        || tern_updater::running_version().is_none_or(|v| release.version <= v)
    {
        Err(InstallError::Unavailable)
    } else if release.asset == Asset::Mac {
        install_bundle(release, archive, bundle.clone(), cx);
        return;
    } else {
        tern_updater::install::start(&archive, &release, bundle)
    };
    match result {
        Ok(()) => {
            set(Phase::Installing { release }, cx);
            cx.quit();
        }
        Err(error) => set(
            Phase::Failed(Failure::Install {
                release,
                archive,
                error,
            }),
            cx,
        ),
    }
}

fn check(cx: &mut App) {
    let Some((_, asset)) = cx.global::<Updater>().installation else {
        return;
    };
    let Some(current) = Version::parse(running()) else {
        set(Phase::Unavailable(Unavailable::NotReleased), cx);
        return;
    };
    let http = cx.global::<Updater>().http.clone();
    set(Phase::Checking, cx);
    cx.spawn(async move |cx| {
        let answer = cx
            .background_executor()
            .spawn(async move {
                let key: PublicKey = openpgp::release_key()
                    .map_err(|error| tern_updater::CheckError::Release(error.into()))?;
                tern_updater::fetch::check_for(http.as_ref(), &key, current, seconds_now(), asset)
            })
            .await;
        cx.update(|cx| {
            // A download the person started meanwhile wins over this answer.
            if !matches!(phase(cx), Phase::Checking) {
                return;
            }
            let phase = match answer {
                Ok(Check::UpToDate { latest }) => Phase::UpToDate { latest },
                Ok(Check::Available(release)) => Phase::Available(release),
                Err(error) => Phase::Failed(Failure::Check(error)),
            };
            set(phase, cx);
        });
    })
    .detach();
}

/// Downloads `release` and, once it is ready, asks in `window` whether to
/// restart, since the person asked for the update there.
fn download(release: Release, window: AnyWindowHandle, cx: &mut App) {
    let Some(folder) = tern_updater::download_folder() else {
        set(Phase::Unavailable(Unavailable::NotBundled), cx);
        return;
    };
    let http = cx.global::<Updater>().http.clone();
    let received = Arc::new(AtomicU64::new(0));
    set(
        Phase::Downloading {
            release: release.clone(),
            received: 0,
        },
        cx,
    );
    let task = cx.background_executor().spawn({
        let (release, received) = (release.clone(), received.clone());
        async move {
            tern_updater::fetch::download(http.as_ref(), &release, &folder, &mut |bytes| {
                received.store(bytes, Ordering::Relaxed)
            })
        }
    });
    // The share received shows while the download runs.
    cx.spawn({
        let received = received.clone();
        async move |cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(250))
                    .await;
                let downloading = cx.update(|cx| {
                    let bytes = received.load(Ordering::Relaxed);
                    let mut downloading = false;
                    cx.update_global::<Updater, _>(|updater, _| {
                        if let Phase::Downloading { received, .. } = &mut updater.phase {
                            *received = bytes;
                            downloading = true;
                        }
                    });
                    cx.refresh_windows();
                    downloading
                });
                if !downloading {
                    break;
                }
            }
        }
    })
    .detach();
    cx.spawn(async move |cx| {
        let archive = task.await;
        cx.update(|cx| {
            let archive = match archive {
                Ok(archive) => archive,
                Err(error) => {
                    set(Phase::Failed(Failure::Download { release, error }), cx);
                    return;
                }
            };
            set(Phase::Ready { release, archive }, cx);
            // A window closed meanwhile has nobody to ask.
            let _ = window.update(cx, |_, window, cx| {
                // Another dialog waits for an answer of its own; the restart
                // button still offers the update after it.
                if !window.has_active_dialog(cx) {
                    ask_to_install(Asked::ByItself, window, cx);
                }
            });
        });
    })
    .detach();
}

fn install_bundle(release: Release, archive: PathBuf, bundle: PathBuf, cx: &mut App) {
    set(
        Phase::Installing {
            release: release.clone(),
        },
        cx,
    );
    cx.spawn(async move |cx| {
        let installed = cx
            .background_executor()
            .spawn({
                let (release, archive) = (release.clone(), archive.clone());
                async move { tern_updater::install::start(&archive, &release, &bundle) }
            })
            .await;
        cx.update(|cx| match installed {
            Ok(()) => bundle_installed(release, cx),
            Err(error) => set(
                Phase::Failed(Failure::Install {
                    release,
                    archive,
                    error,
                }),
                cx,
            ),
        });
    })
    .detach();
}

fn bundle_installed(release: Release, cx: &mut App) {
    // The person could have edited another file while the bundle was checked.
    set(Phase::Installed { release }, cx);
    (cx.global::<Updater>().save)(cx);
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::Arc;

    use gpui_kit::component::Root;
    use gpui_kit::{App, AppContext as _, Empty, Global, TestAppContext};
    use tern_updater::{Action, Asset, Failure, InstallError, Phase, Release, Version, Web};

    use super::testing::{downloaded, downloading, found, put};
    use super::{Updater, act, after_save, bundle_installed, dismiss_offer, offer, phase};

    fn ready(asset: Asset, save: fn(&mut App)) -> Updater {
        Updater {
            phase: Phase::Ready {
                release: Release {
                    asset,
                    version: Version::parse("2.20270101.0").unwrap(),
                    sha256: "a".repeat(64),
                    size: 1,
                },
                archive: PathBuf::from("fixture"),
            },
            installation: Some((PathBuf::new(), asset)),
            save,
            http: Arc::new(Web::new("fixture")),
            answered: None,
        }
    }

    #[gpui_kit::test]
    fn unsaved_edits_block_every_installer_and_keep_the_download(cx: &mut TestAppContext) {
        cx.update(gpui_kit::component::init);
        let (_, cx) = cx.add_window_view(|window, cx| Root::new(cx.new(|_| Empty), window, cx));
        for asset in [Asset::Mac, Asset::Deb, Asset::Arch, Asset::Windows] {
            let updater = ready(asset, |cx| after_save(false, cx));
            let Phase::Ready { release, archive } = updater.phase.clone() else {
                unreachable!()
            };
            cx.update(|window, cx| {
                cx.set_global(updater);
                act(window, cx);
            });
            cx.run_until_parked();
            cx.simulate_keystrokes("enter");
            cx.run_until_parked();
            cx.update(|_, cx| {
                assert_eq!(
                    phase(cx),
                    &Phase::Failed(Failure::Install {
                        release,
                        archive,
                        error: InstallError::Unsaved,
                    })
                );
                assert_eq!(phase(cx).action(), Action::Install);
            });
        }
    }

    #[gpui_kit::test]
    fn cancelling_a_save_keeps_the_download_or_the_already_installed_bundle(
        cx: &mut TestAppContext,
    ) {
        struct Prompts(usize);
        impl Global for Prompts {}

        cx.update(gpui_kit::component::init);
        let (_, cx) = cx.add_window_view(|window, cx| Root::new(cx.new(|_| Empty), window, cx));
        // Cancel by leaving the save callback unanswered.
        let updater = ready(Asset::Mac, |cx| cx.global_mut::<Prompts>().0 += 1);
        let offered = updater.phase.clone();
        cx.update(|window, cx| {
            cx.set_global(Prompts(0));
            cx.set_global(updater);
            act(window, cx);
        });
        cx.run_until_parked();
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        cx.update(|window, cx| {
            assert_eq!(cx.global::<Prompts>().0, 1);
            assert_eq!(phase(cx), &offered);

            // An installation on a later attempt finishes while new edits are pending.
            let release = offered.release().unwrap().clone();
            bundle_installed(release.clone(), cx);
            assert_eq!(cx.global::<Prompts>().0, 2);
            assert_eq!(
                phase(cx),
                &Phase::Installed {
                    release: release.clone()
                }
            );
            after_save(false, cx);
            act(window, cx);
            assert_eq!(phase(cx), &Phase::Installed { release });
            assert_eq!(phase(cx).action(), Action::None);
            assert_eq!(cx.global::<Prompts>().0, 2);
        });
    }

    /// Which release the callout tells of, and whether it is downloaded.
    fn told(cx: &App) -> Option<(u64, bool)> {
        offer(cx).map(|offer| (offer.version.count, offer.downloaded))
    }

    #[gpui_kit::test]
    fn a_closed_callout_stays_away_until_a_newer_release(cx: &mut TestAppContext) {
        cx.update(gpui_kit::component::init);
        let (_, cx) = cx.add_window_view(|window, cx| Root::new(cx.new(|_| Empty), window, cx));
        cx.update(|window, cx| {
            assert_eq!(told(cx), None);
            put(Phase::Checking, cx);
            assert_eq!(told(cx), None);
            // The check at launch finds a release.
            found(0, cx);
            assert_eq!(told(cx), Some((0, false)));
            // Nobody answered, so a timed check brings it back.
            put(Phase::Checking, cx);
            assert_eq!(told(cx), None);
            found(0, cx);
            assert_eq!(told(cx), Some((0, false)));

            dismiss_offer(window, cx);
            assert_eq!(told(cx), None);
            // The button still offers it.
            assert_eq!(phase(cx).action(), Action::Download);
            put(Phase::Checking, cx);
            found(0, cx);
            assert_eq!(told(cx), None);
            found(1, cx);
            assert_eq!(told(cx), Some((1, false)));
        });
    }

    #[gpui_kit::test]
    fn taking_the_updates_step_answers_the_callout(cx: &mut TestAppContext) {
        cx.update(gpui_kit::component::init);
        let (_, cx) = cx.add_window_view(|window, cx| Root::new(cx.new(|_| Empty), window, cx));
        cx.update(|window, cx| {
            found(0, cx);
            downloading(0, cx);
            assert_eq!(told(cx), None);
            downloaded(0, cx);
            assert_eq!(told(cx), Some((0, true)));
            // It asks before tern restarts.
            act(window, cx);
            assert_eq!(told(cx), None);
        });
        cx.run_until_parked();
        // "Later" keeps the download, and the button.
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert_eq!(phase(cx).action(), Action::Install);
            assert_eq!(told(cx), None);
        });
    }
}
