//! Files on disk as upstream's asset code reads and writes them: Node's `fs.realpath`, which
//! keeps each name as written (`resolveCanonicalFile`), opening a media file so a swapped-in link
//! or FIFO is refused (`MediaFile.ts`), and receiving an upload (`storeAttachmentUpload`).

use std::fs::{File, Metadata};
use std::io::{self, Read, Write};
use std::path::Path;

use bytes::Bytes;
use http_body_util::BodyExt;

use super::media;
use super::platform;
use tern_server_files::access::{self, Identity};
use tern_server_files::{ServerPaths, node};

/// The most links on the way to a file before they are taken for a circle.
const MOST_LINKS: usize = 40;

/// Node's JavaScript `fs.realpath`: links resolved one name at a time, every other name kept as
/// written, so on a case-insensitive disk a name keeps the case it was given.
pub fn js_real_path(path: &str) -> io::Result<String> {
    let start = node::resolve(&[path]).ok_or_else(|| io::Error::other("a relative path"))?;
    let (mut resolved, mut pending) = split_root(&start);
    let mut links = 0;
    while let Some(part) = pending.pop() {
        let candidate = node::join(&[&resolved, &part]);
        let metadata = std::fs::symlink_metadata(&candidate)?;
        if !metadata.file_type().is_symlink() {
            resolved = candidate;
            continue;
        }
        links += 1;
        if links > MOST_LINKS {
            return Err(io::Error::other(format!(
                "too many links on the way to {path}"
            )));
        }
        let target = tern_server_files::plain(std::fs::read_link(&candidate)?);
        let target = target.to_string_lossy();
        let next = node::resolve(&[&resolved, &target]).unwrap_or_else(|| start.clone());
        // The target's names are walked next, from its root, then what was left.
        let (root, names) = split_root(&next);
        pending.extend(names);
        resolved = root;
    }
    Ok(resolved)
}

/// What an absolute path starts from, such as `/` or `C:\`, and the names after it, last first.
fn split_root(path: &str) -> (String, Vec<String>) {
    let mut root = path.to_owned();
    let mut names = Vec::new();
    loop {
        let above = node::dirname(&root);
        if above == root {
            return (root, names);
        }
        names.push(node::basename(&root));
        root = above;
    }
}

/// `resolveCanonicalFile`: the file a path names once links are resolved, or `None` when there
/// is none, it is not a regular file, or it is one of the server's own databases and secrets.
pub fn canonical_file(path: &str, paths: &ServerPaths) -> io::Result<Option<String>> {
    let canonical = match js_real_path(path) {
        Ok(canonical) => canonical,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    match std::fs::metadata(&canonical) {
        Ok(metadata) if metadata.is_file() => {}
        Ok(_) => return Ok(None),
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    }
    Ok((!paths.is_internal(&canonical)).then_some(canonical))
}

/// A media file opened by `openMediaFile`, with the metadata it was opened with.
pub struct Opened {
    file: File,
    info: Metadata,
    identity: Identity,
}

impl Opened {
    pub fn new(file: File, info: Metadata) -> io::Result<Self> {
        let identity = access::identity(&file)?;
        Ok(Self {
            file,
            info,
            identity,
        })
    }

    pub fn device(&self) -> String {
        self.identity.volume.to_string()
    }

    pub fn inode(&self) -> String {
        self.identity.number.to_string()
    }

    pub fn size(&self) -> u64 {
        self.info.len()
    }

    /// `mediaFileRevision`: identity, size and nanosecond times.
    pub fn revision(&self) -> String {
        let Identity { volume, number } = self.identity;
        format!(
            "{volume}:{number}:{}:{}:{}",
            self.info.len(),
            platform::modified_ns(&self.info),
            platform::changed_ns(&self.info)
        )
    }

    /// The modification time in whole milliseconds, as `mtimeMs` of Node's bigint stats.
    pub fn modified_ms(&self) -> i128 {
        platform::modified_ns(&self.info).div_euclid(1_000_000)
    }

    /// `readMediaFileHeader` and `readImageDimensions`.
    pub fn header_dimensions(&self) -> Option<(u32, u32)> {
        let mut header = vec![0_u8; media::DIMENSIONS_HEADER_BYTES];
        let read = platform::read_at(&self.file, &mut header, 0).ok()?;
        media::image_dimensions(&header[..read])
    }

    pub fn into_file(self) -> File {
        self.file
    }
}

/// `openMediaFile`: the regular file at `text`, opened without following a link and without
/// blocking on a FIFO, when it is still the file `text` names (and the one `identity` names).
pub fn open_media(text: &str, identity: Option<&(String, String)>) -> io::Result<Option<Opened>> {
    let path = Path::new(text);
    if !std::fs::symlink_metadata(path)?.is_file() {
        return Ok(None);
    }
    let before = access::identity_at(path)?;
    let file = access::open(path)?;
    let info = file.metadata()?;
    let opened = Opened::new(file, info)?;
    let named = identity
        .is_none_or(|(device, inode)| opened.device() == *device && opened.inode() == *inode);
    if !opened.info.is_file() || opened.identity.number == 0 || !named {
        return Ok(None);
    }
    // A folder on the way may have become a link, and the file another one.
    if js_real_path(text)? != text || opened.identity != before {
        return Ok(None);
    }
    Ok((access::identity_at(path)? == before).then_some(opened))
}

/// `readImageDimensionsFromHeader`: a file's image size, or `None` when it cannot be read.
pub fn header_dimensions(path: &str) -> Option<(u32, u32)> {
    open_media(path, None).ok()??.header_dimensions()
}

/// How receiving an upload ended.
pub enum Received {
    /// The file is in place, written now or already there with the same bytes.
    Published,
    /// The body had this many bytes, counted up to the first chunk past the size.
    WrongSize(u64),
    /// Another upload with other bytes took the name.
    AlreadyUploaded,
}

fn sha256_file(path: &str) -> io::Result<Vec<u8>> {
    let mut context = aws_lc_rs::digest::Context::new(&aws_lc_rs::digest::SHA256);
    let mut file = File::open(path)?;
    let mut buffer = vec![0_u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        context.update(&buffer[..read]);
    }
    Ok(context.finish().as_ref().to_vec())
}

/// `link`, else a copy that never replaces: `false` when a file is already there.
fn publish(part_path: &str, final_path: &str) -> io::Result<bool> {
    match std::fs::hard_link(part_path, final_path) {
        Ok(()) => return Ok(true),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => return Ok(false),
        Err(_) => {}
    }
    let mut target =
        match platform::new_shared_file(std::fs::OpenOptions::new().write(true).create_new(true))
            .open(final_path)
        {
            Ok(target) => target,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => return Ok(false),
            Err(error) => return Err(error),
        };
    io::copy(&mut File::open(part_path)?, &mut target)?;
    Ok(true)
}

/// Writes an upload's body to `part_path`, taking chunks while the count stays within `size`,
/// then publishes it as `final_path` without replacing a file already there.
pub async fn receive<B>(
    size: u64,
    final_path: &str,
    part_path: &str,
    mut body: B,
) -> io::Result<Received>
where
    B: hyper::body::Body<Data = Bytes> + Unpin,
{
    std::fs::create_dir_all(node::dirname(final_path))?;
    let mut part = File::create(part_path)?;
    let mut received: u64 = 0;
    while let Some(frame) = body.frame().await {
        let frame = frame.map_err(|_| io::Error::other("the upload's body failed"))?;
        let Ok(chunk) = frame.into_data() else {
            continue;
        };
        received += chunk.len() as u64;
        if received > size {
            break;
        }
        part.write_all(&chunk)?;
    }
    part.flush()?;
    drop(part);
    if received != size {
        return Ok(Received::WrongSize(received));
    }
    if publish(part_path, final_path)? {
        return Ok(Received::Published);
    }
    if std::fs::metadata(final_path)?.len() != received
        || sha256_file(part_path)? != sha256_file(final_path)?
    {
        return Ok(Received::AlreadyUploaded);
    }
    Ok(Received::Published)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tern_server_files::links;

    #[test]
    fn real_paths_resolve_links_and_keep_names_as_written() {
        let dir = tempfile::tempdir().unwrap();
        let root = js_real_path(&dir.path().to_string_lossy()).unwrap();
        let at = |names: &[&str]| node::join(&[&[root.as_str()], names].concat());
        let image = at(&["Real", "a.png"]);
        std::fs::create_dir(at(&["Real"])).unwrap();
        std::fs::write(&image, b"x").unwrap();
        links::make(at(&["Real"]).as_ref(), at(&["link"]).as_ref()).unwrap();
        assert_eq!(js_real_path(&at(&["link", "a.png"])).unwrap(), image);
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink("../Real/a.png", at(&["Real", "rel.png"])).unwrap();
            assert_eq!(js_real_path(&at(&["Real", "rel.png"])).unwrap(), image);
        }
        assert!(js_real_path(&at(&["missing", "a.png"])).is_err());
        links::make(at(&["Real"]).as_ref(), at(&["Real", "again"]).as_ref()).unwrap();
        let circle = ["Real"]
            .into_iter()
            .chain(["again"; 41])
            .collect::<Vec<_>>();
        assert!(js_real_path(&at(&circle)).is_err());
    }

    #[test]
    fn a_link_is_not_opened_as_media() {
        let dir = tempfile::tempdir().unwrap();
        let root = js_real_path(&dir.path().to_string_lossy()).unwrap();
        let [folder, link] = ["folder", "link"].map(|name| node::join(&[&root, name]));
        let [image, linked] = [&folder, &link].map(|folder| node::join(&[folder, "a.png"]));
        std::fs::create_dir(&folder).unwrap();
        std::fs::write(&image, b"x").unwrap();
        links::make(folder.as_ref(), link.as_ref()).unwrap();
        let opened = open_media(&image, None).unwrap().unwrap();
        // Through a folder that is a link, and a link itself.
        assert!(open_media(&linked, None).unwrap().is_none());
        assert!(open_media(&link, None).unwrap().is_none());
        let identity = (opened.device(), opened.inode());
        assert!(open_media(&image, Some(&identity)).unwrap().is_some());
        let other = (opened.device(), "1".to_owned());
        assert!(open_media(&image, Some(&other)).unwrap().is_none());
    }

    #[tokio::test]
    async fn an_upload_is_published_once_and_never_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_string_lossy().into_owned();
        let body = |bytes: &'static [u8]| http_body_util::Full::new(Bytes::from_static(bytes));
        let target = format!("{root}/x.txt");
        let part = |n: u8| format!("{root}/x.txt.{n}.part");
        assert!(matches!(
            receive(5, &target, &part(1), body(b"hello")).await.unwrap(),
            Received::Published
        ));
        assert!(matches!(
            receive(5, &target, &part(2), body(b"hello")).await.unwrap(),
            Received::Published
        ));
        assert!(matches!(
            receive(5, &target, &part(3), body(b"HELLO")).await.unwrap(),
            Received::AlreadyUploaded
        ));
        assert!(matches!(
            receive(5, &target, &part(4), body(b"hello!"))
                .await
                .unwrap(),
            Received::WrongSize(6)
        ));
        assert_eq!(std::fs::read(&target).unwrap(), b"hello");
    }
}
