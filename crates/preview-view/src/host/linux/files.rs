//! WebKitGTK has no per-navigation read root for file URLs. A private scheme
//! serves regular files from explicitly granted directories via descriptors.
//! The kernel enforces confinement even if a symlink is replaced mid-request.

#![allow(unsafe_code)]

use std::cell::RefCell;
use std::collections::HashMap;
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use gtk::{gio, glib};
use rustix::fs::{self, Mode, OFlags, ResolveFlags};
use url::Url;
use uuid::Uuid;
use webkit2gtk::{SecurityManagerExt as _, URISchemeRequestExt as _, WebContextExt as _};

const SCHEME: &str = "tern-preview-file";

#[derive(Default)]
pub(super) struct Files(RefCell<HashMap<String, Root>>);

struct Root {
    folder: PathBuf,
    fd: OwnedFd,
}

impl Files {
    pub(super) fn register(context: &webkit2gtk::WebContext) -> Option<Rc<Self>> {
        let files = Rc::new(Self::default());
        let security = context.security_manager()?;
        security.register_uri_scheme_as_display_isolated(SCHEME);
        security.register_uri_scheme_as_cors_enabled(SCHEME);
        security.register_uri_scheme_as_secure(SCHEME);
        let granted = Rc::downgrade(&files);
        context.register_uri_scheme(SCHEME, move |request| {
            let result = granted.upgrade().and_then(|files| files.resource(request));
            match result {
                Some((fd, length, mime)) => {
                    // SAFETY: fd is owned and verified as a regular file. The
                    // GIO stream takes ownership and closes it after the reply.
                    let stream = unsafe { gio::UnixInputStream::take_fd(fd) };
                    request.finish(&stream, length, Some(mime.as_ref()));
                }
                None => request.finish_error(&mut glib::Error::new(
                    gio::IOErrorEnum::NotFound,
                    "The preview could not read this file.",
                )),
            }
        });
        Some(files)
    }

    pub(super) fn grant(&self, path: &Path, root: &Path) -> Option<String> {
        let folder = root.canonicalize().ok()?;
        let path = path.canonicalize().ok()?;
        let relative = path.strip_prefix(&folder).ok()?;
        let encoded = Url::from_file_path(Path::new("/").join(relative)).ok()?;
        let mut roots = self.0.borrow_mut();
        let id = if let Some((id, _)) = roots.iter().find(|(_, root)| root.folder == folder) {
            id.clone()
        } else {
            let fd = fs::open(
                &folder,
                OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC,
                Mode::empty(),
            )
            .ok()?;
            let id = Uuid::new_v4().simple().to_string();
            roots.insert(id.clone(), Root { fd, folder });
            id
        };
        Some(format!("{SCHEME}://{id}{}", encoded.path()))
    }

    pub(super) fn is_scheme(uri: &str) -> bool {
        uri.split_once(':')
            .is_some_and(|(scheme, _)| scheme.eq_ignore_ascii_case(SCHEME))
    }

    pub(super) fn address(&self, uri: &str) -> Option<String> {
        let url = Url::parse(uri).ok()?;
        let (id, relative) = parse(&url)?;
        let roots = self.0.borrow();
        let root = roots.get(id)?;
        let mut file = Url::from_file_path(root.folder.join(relative)).ok()?;
        file.set_query(url.query());
        file.set_fragment(url.fragment());
        Some(file.into())
    }

    fn resource(
        &self,
        request: &webkit2gtk::URISchemeRequest,
    ) -> Option<(OwnedFd, i64, mime_guess::Mime)> {
        if request
            .http_method()
            .as_deref()
            .is_some_and(|method| method != "GET" && method != "HEAD")
        {
            return None;
        }
        let url = Url::parse(&request.uri()?).ok()?;
        let (id, relative) = parse(&url)?;
        let roots = self.0.borrow();
        let root = roots.get(id)?;
        let (fd, length) = open_file(&root.fd, &relative)?;
        let mime = mime_guess::from_path(relative).first_or_octet_stream();
        Some((fd, length, mime))
    }
}

fn parse(url: &Url) -> Option<(&str, PathBuf)> {
    if url.scheme() != SCHEME
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
    {
        return None;
    }
    let id = url.host_str()?;
    let path = Url::parse(&format!("file://{}", url.path()))
        .ok()?
        .to_file_path()
        .ok()?;
    let relative = path.strip_prefix("/").ok()?.to_owned();
    (!relative.as_os_str().is_empty()).then_some((id, relative))
}

fn open_file(root: &OwnedFd, relative: &Path) -> Option<(OwnedFd, i64)> {
    let fd = fs::openat2(
        root,
        relative,
        OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NONBLOCK | OFlags::NOCTTY,
        Mode::empty(),
        ResolveFlags::BENEATH | ResolveFlags::NO_MAGICLINKS,
    )
    .ok()?;
    let stat = fs::fstat(&fd).ok()?;
    (fs::FileType::from_raw_mode(stat.st_mode) == fs::FileType::RegularFile)
        .then_some((fd, stat.st_size))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_resources_are_confined_to_the_open_directory() {
        let scratch = tempfile::tempdir().unwrap();
        let folder = scratch.path().join("site");
        std::fs::create_dir(&folder).unwrap();
        std::fs::write(folder.join("index.html"), "ok").unwrap();
        std::fs::write(scratch.path().join("private.html"), "private").unwrap();
        std::os::unix::fs::symlink("index.html", folder.join("inside.html")).unwrap();
        std::os::unix::fs::symlink("../private.html", folder.join("outside.html")).unwrap();
        let root = fs::open(&folder, OFlags::PATH | OFlags::DIRECTORY, Mode::empty()).unwrap();
        assert_eq!(open_file(&root, Path::new("index.html")).unwrap().1, 2);
        assert_eq!(open_file(&root, Path::new("inside.html")).unwrap().1, 2);
        assert!(open_file(&root, Path::new("outside.html")).is_none());
        assert!(open_file(&root, Path::new("../private.html")).is_none());
        fs::mknodat(&root, "pipe", fs::FileType::Fifo, Mode::RUSR, 0).unwrap();
        assert!(open_file(&root, Path::new("pipe")).is_none());
    }

    #[test]
    fn only_authorized_file_origins_round_trip_to_file_addresses() {
        let scratch = tempfile::tempdir().unwrap();
        let path = scratch.path().join("an #.html");
        std::fs::write(&path, "ok").unwrap();
        let files = Files::default();
        let uri = files.grant(&path, scratch.path()).unwrap();
        assert!(uri.ends_with("/an%20%23.html"));
        let displayed = files.address(&format!("{uri}?a=1#part")).unwrap();
        assert_eq!(
            Url::parse(&displayed).unwrap().to_file_path().unwrap(),
            path
        );
        assert!(displayed.ends_with("?a=1#part"));
        assert!(
            files
                .address("tern-preview-file://ungranted/an%20%23.html")
                .is_none()
        );
        assert!(
            files
                .grant(&path, &scratch.path().join("different"))
                .is_none()
        );
    }
}
