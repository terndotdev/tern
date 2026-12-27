//! Puts the updater where a test of a crate that shows it needs it, with
//! nothing checked or downloaded. The releases are made up, of one day and
//! told apart by their `count`. Behind the `testing` feature.

use std::io::Write;
use std::path::PathBuf;
use std::sync::Arc;

use gpui_kit::App;
use tern_updater::{Asset, Failure, FetchError, Http, Phase, Release, Version};

use super::{Updater, phase, set};

/// No network, so that a step a test takes reaches none.
struct Offline;

impl Http for Offline {
    fn get(&self, url: &str, _: u64) -> Result<Vec<u8>, FetchError> {
        Err(FetchError::Unreachable(url.to_owned()))
    }

    fn download(
        &self,
        url: &str,
        _: u64,
        _: &mut dyn Write,
        _: &mut dyn FnMut(u64),
    ) -> Result<(), FetchError> {
        Err(FetchError::Unreachable(url.to_owned()))
    }
}

/// Whether a release was asked for and did not come, as there is no network.
pub fn tried_to_download(cx: &App) -> bool {
    matches!(phase(cx), Phase::Failed(Failure::Download { .. }))
}

/// A check found a release.
pub fn found(count: u64, cx: &mut App) {
    put(Phase::Available(release(count)), cx);
}

/// A release is on its way.
pub fn downloading(count: u64, cx: &mut App) {
    let release = release(count);
    let received = release.size / 2;
    put(Phase::Downloading { release, received }, cx);
}

/// A release is downloaded, and tern can restart into it.
pub fn downloaded(count: u64, cx: &mut App) {
    let release = release(count);
    let archive = PathBuf::from("fixture");
    put(Phase::Ready { release, archive }, cx);
}

pub(crate) fn put(phase: Phase, cx: &mut App) {
    if !cx.has_global::<Updater>() {
        cx.set_global(Updater {
            phase: Phase::Idle,
            installation: None,
            save: |_| {},
            http: Arc::new(Offline),
            answered: None,
        });
    }
    set(phase, cx);
}

fn release(count: u64) -> Release {
    Release {
        asset: Asset::Mac,
        version: Version {
            major: 1,
            date: 20270102,
            count,
        },
        sha256: "a".repeat(64),
        size: 400,
    }
}
