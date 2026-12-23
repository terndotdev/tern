//! How an account folder shares an entry of the default home: a symlink, or
//! on Windows, which makes one only in Developer Mode or for an
//! administrator, what needs neither.

#[cfg(any(windows, test))]
mod second_names;

#[cfg(windows)]
mod junction;
#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;

#[cfg(unix)]
pub(super) use unix::{Links, private_dir};
#[cfg(windows)]
pub(super) use windows::{Links, private_dir};
