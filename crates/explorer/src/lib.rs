//! Files: the tree of the folder of the thread on screen, as upstream's
//! Files surface lists it (`FileBrowserPanel` in
//! `upstream/apps/web/src/components/files`, drawn there by `@pierre/trees`).
//! The server lists one folder at a time as the user opens it (`tree`), in
//! Pierre's order (`order`), with Pierre's file icons (`icons`), and the
//! folders a tree had open are kept for the next time it shows
//! (`remembered`), with the rest the tab keeps between launches (`kept`). The tab previews a file beside the tree, with the path
//! to it as breadcrumbs (`location`).

#![warn(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod icon_tables;
pub mod icons;
pub mod kept;
pub mod location;
pub mod order;
pub mod remembered;
#[cfg(any(test, feature = "testing"))]
pub mod testing;
pub mod tree;
