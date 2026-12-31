use std::path::PathBuf;
use std::time::{Duration, SystemTime};

use tern_devices::device::ScreenShape;

use super::super::{DeviceArt, last_changed};

fn screen(chrome: Option<&str>) -> ScreenShape {
    ScreenShape {
        width: 1200.,
        height: 2600.,
        radii: [180.; 4],
        scale: 3.,
        chrome: chrome.map(str::to_owned),
        mask: None,
        built_in: true,
    }
}

/// A file of a test's own, gone when the test ends.
struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("tern-{name}-{}", std::process::id()));
        std::fs::write(&path, "one").unwrap();
        Self(path)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

#[test]
fn art_is_read_again_once_xcode_changes_a_file_it_is_from() {
    let file = Scratch::new("device-art");
    let mut art = DeviceArt::of_shapes(vec![screen(None)]);
    art.files = vec![(file.0.clone(), last_changed(&file.0))];
    assert!(art.is_current());
    // An update of Xcode in its place.
    let later = SystemTime::now() + Duration::from_secs(60);
    let updated = std::fs::File::options().write(true).open(&file.0).unwrap();
    updated.set_modified(later).unwrap();
    assert!(!art.is_current());
    art.files = vec![(file.0.clone(), last_changed(&file.0))];
    assert!(art.is_current());
    std::fs::remove_file(&file.0).unwrap();
    assert!(!art.is_current());
}

#[test]
fn art_that_lacked_something_is_read_again() {
    // simctl did not know the device, or failed.
    assert!(!DeviceArt::default().is_current());
    // Xcode had not installed the device's frame yet.
    let chrome = Some("com.apple.dt.devicekit.chrome.phone11");
    assert!(!DeviceArt::of_shapes(vec![screen(chrome)]).is_current());
}
