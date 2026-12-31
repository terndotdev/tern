//! What simulators look like, kept until tern quits. Reading it runs `simctl`
//! and `plutil`, which takes long enough to see a device open without its
//! frame, so a device that opens again starts with what was read before.
//!
//! What is kept can be old: the user can pick another Xcode with
//! `xcode-select`, or update the one they have, while tern runs. So each open
//! still asks which Xcode is in use and looks at the dates of the files, and
//! reads everything again only when one of them changed.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use gpui_kit::{App, AsyncApp, BorrowAppContext as _, Global};

use super::DeviceArt;

/// What was read of each simulator, by UDID, with each Xcode.
#[derive(Default)]
struct Cache {
    /// The developer folder is `None` when no Xcode was found.
    art: HashMap<(String, Option<PathBuf>), Arc<DeviceArt>>,
    /// The developer folder that each Xcode setting last stood for.
    developer_dirs: HashMap<Option<String>, Option<PathBuf>>,
}

impl Global for Cache {}

/// How simulator `udid` looked as last read with the Xcode setting `chosen`.
pub fn kept(udid: &str, chosen: &Option<String>, cx: &App) -> Option<Arc<DeviceArt>> {
    let cache = cx.try_global::<Cache>()?;
    let developer_dir = cache.developer_dirs.get(chosen)?.clone();
    let art = cache.art.get(&(udid.to_owned(), developer_dir))?;
    Some(art.clone())
}

/// Keeps `art` as what was read of `udid` with the Xcode at `chosen`.
#[cfg(test)]
pub(crate) fn keep(udid: &str, chosen: Option<&str>, art: Arc<DeviceArt>, cx: &mut App) {
    let developer_dir = crate::xcode::developer_dir(chosen);
    let cache = cx.default_global::<Cache>();
    let chosen = chosen.map(str::to_owned);
    cache.developer_dirs.insert(chosen, developer_dir.clone());
    cache.art.insert((udid.to_owned(), developer_dir), art);
}

/// How simulator `udid` looks with the Xcode setting `chosen`: what is kept
/// while it is current, else read from Xcode, and kept from then on.
pub async fn read(udid: String, chosen: Option<String>, cx: &mut AsyncApp) -> Arc<DeviceArt> {
    let background = cx.background_executor().clone();
    let developer_dir = background
        .spawn({
            let chosen = chosen.clone();
            async move { crate::xcode::developer_dir(chosen.as_deref()) }
        })
        .await;
    let key = (udid, developer_dir);
    let kept = cx.update(|cx| cx.default_global::<Cache>().art.get(&key).cloned());
    let (key, art) = background
        .spawn(async move {
            let art = kept
                .filter(|art| art.is_current())
                .unwrap_or_else(|| Arc::new(super::load(&key.0, key.1.as_deref())));
            (key, art)
        })
        .await;
    cx.update(|cx| {
        cx.update_global(|cache: &mut Cache, _| {
            cache.developer_dirs.insert(chosen, key.1.clone());
            cache.art.insert(key, art.clone());
        })
    });
    art
}

#[cfg(test)]
mod tests;
