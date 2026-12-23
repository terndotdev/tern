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
use tern_updater::{Action, Check, Failure, Phase, Release, Unavailable, Version, Web};

use crate::{Asked, confirm_install};

/// Where the update stands, for every window.
pub struct Updater {
    phase: Phase,
    /// The bundle tern runs from, once it is known to update itself.
    bundle: Option<PathBuf>,
    http: Arc<Web>,
    quit: fn(&mut App),
}

impl Global for Updater {}

/// What the settings and the sidebar show: not looked yet before
/// [`init`], as in a test's window.
pub fn phase(cx: &App) -> &Phase {
    static NOT_STARTED: Phase = Phase::Idle;
    cx.try_global::<Updater>()
        .map_or(&NOT_STARTED, |updater| &updater.phase)
}

/// The version tern runs.
pub fn running() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// Sets up the updater: finds out whether this tern updates itself, then
/// looks for a release now and every [`tern_updater::CHECK_INTERVAL`].
/// `quit` quits tern once an update is in place, to open the new version.
pub fn init(quit: fn(&mut App), cx: &mut App) {
    if cx.has_global::<Updater>() {
        return;
    }
    let user_agent = format!("tern/{}", running());
    cx.set_global(Updater {
        phase: Phase::Idle,
        bundle: None,
        http: Arc::new(Web::new(&user_agent)),
        quit,
    });
    cx.spawn(async move |cx| {
        // codesign reads the whole app to check its signature, so off the
        // main thread.
        let available = cx
            .background_executor()
            .spawn(async {
                let executable = std::env::current_exe().map_err(|_| Unavailable::NotBundled)?;
                tern_updater::install::availability(&executable)
            })
            .await;
        let available = cx.update(|cx| match available {
            Ok(bundle) => {
                cx.update_global::<Updater, _>(|updater, _| updater.bundle = Some(bundle));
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
            cx.update(|cx| {
                if phase(cx).may_check_again() {
                    check(cx);
                }
            });
            cx.background_executor()
                .timer(tern_updater::CHECK_INTERVAL)
                .await;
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
    let (Phase::Ready { release, archive }
    | Phase::Failed(Failure::Install {
        release, archive, ..
    })) = phase(cx).clone()
    else {
        return;
    };
    let version = release.version.to_string();
    confirm_install(&version, asked, window, cx, move |_, cx| {
        install(release.clone(), archive.clone(), cx)
    });
}

fn check(cx: &mut App) {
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
                tern_updater::fetch::check(http.as_ref(), &key, current, seconds_now())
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

fn install(release: Release, archive: PathBuf, cx: &mut App) {
    let Some(bundle) = cx.global::<Updater>().bundle.clone() else {
        return;
    };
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
                let (release, archive, bundle) = (release.clone(), archive.clone(), bundle.clone());
                async move {
                    let leftover = tern_updater::install::install(&archive, &release, &bundle)?;
                    tern_updater::install::relaunch(&bundle, &leftover)
                }
            })
            .await;
        cx.update(|cx| match installed {
            // The new app is in place and the helper waits for this tern
            // to quit before it opens it. Quitting asks about unsaved files
            // first, as any quit does.
            Ok(()) => {
                set(Phase::Installed { release }, cx);
                let quit = cx.global::<Updater>().quit;
                quit(cx);
            }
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
