//! Systems whose crashes tern does not hear. A run they end is reported as one
//! that stopped, without saying where.

use std::collections::HashSet;
use std::io;

use super::Image;

pub(super) fn hear() -> io::Result<()> {
    Err(io::Error::other("tern does not know this system's crashes"))
}

pub(super) fn new_images(_: &HashSet<(usize, usize)>) -> Vec<Image> {
    Vec::new()
}
