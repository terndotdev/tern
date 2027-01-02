//! A separate terminal may run login while the server is installing or
//! removing Codex. Lock the stable parent across processes, never the release
//! directory that removal renames. Acquisition is always nonblocking.
use super::local::runnable;
use super::{
    Active, Error, Installation, PROGRAMS, Release, Target, blocking, read_record, verify_existing,
};
use aws_lc_rs::digest::{Context, SHA256};
use std::fs::{File, Metadata};
use std::io::Read;
use std::path::{Path, PathBuf};
use tern_server_paths::access::{self, Identity};
use tern_server_store::file_lock::{self, FileLock};

type Manifest = [(u64, &'static str); PROGRAMS.len()];

// For each Release::pinned target, check the compressed size and SHA-256
// before streaming the PROGRAMS from codex-package-<target> in that order.
// Each pair is the uncompressed length and SHA-256.
fn pinned(release: &Release) -> Result<Manifest, Error> {
    if release.version() != "0.166.0" {
        return Err(Error::Integrity);
    }
    Ok(match release.target() {
        Target::MacArm64 => [
            (
                268972064,
                "39acf979729dd290f9a24ee38b2914e036c91b65952872e28ae2a6b88a7db7c1",
            ),
            (
                69182864,
                "fd37051bfdce0b65cf22a7077e265720a7bd6709d5e400dcbc26197f3041400a",
            ),
            (
                4030432,
                "db94328a1765b7d5fd4ee6a94442ebf24a78d1fce246fe3219b578561ab3dfc1",
            ),
        ],
        Target::MacX64 => [
            (
                289445104,
                "1361e18268866b7f9f5e8703fabcea0a2a990a439eedcce03940abb4ba9eaaeb",
            ),
            (
                73183424,
                "9d96de017ecec30ec3f8689f489584151c167c255a787dc6e297b6edc9ebe08c",
            ),
            (
                4437184,
                "0fa6cfa34402f8654ebb149d1ab7d891a1b39eb5983a9641cc3c04fb9d887aa2",
            ),
        ],
        Target::LinuxArm64 => [
            (
                277549176,
                "f2e6c980c937e734644bed1b4a9a018d3e63a0ccbe71aafc85c86a8c6e4b462a",
            ),
            (
                70838624,
                "587436a943a59c18cabdbe83f07800d237b60ddd2e0f54d05b23d8b37a0b36f4",
            ),
            (
                4506992,
                "e36d0eb52e70696bdf1781392722e05a21bb91d3b7b762ef5ec20e5df2ec687b",
            ),
        ],
        Target::LinuxX64 => [
            (
                319346888,
                "b8a11fedf24b2dfb59a70c9e52b030f9a508dcd49cd2dd0d41956f4c785156b8",
            ),
            (
                77997328,
                "657f4e902726e05867c937b583049d5997e057f8cd0ab40450633c9c9ef8d630",
            ),
            (
                5408904,
                "e62198eb19b136b88c330af83647b5a962cb99b6b1f066758568f12de1974849",
            ),
        ],
        Target::WindowsX64 => [
            (
                371735856,
                "9d563ee4e0441ff9d59d612013e0460ddf8e5709735c2d9f6b98b7ef8ca4eb42",
            ),
            (
                79101744,
                "977c1f01c9efac0bfe1b9032717c95f92e1c965c8441a8dacbfe824c5c79a527",
            ),
            (
                4218880,
                "14231169855ec5205cf5a1b6f1db358ff4aed4247c86b69ce8aae647c77f6680",
            ),
        ],
        Target::WindowsArm64 => return Err(Error::Integrity),
    })
}

pub(super) fn maintenance(directory: &Path) -> Result<FileLock, Error> {
    let tools = file_lock::of_folder(directory.parent().ok_or(Error::Record)?)?;
    FileLock::exclusive(tools).map_err(|_| Error::InUse)
}

/// Which file one is, when it last changed and how long it is.
#[derive(PartialEq)]
struct Stamp {
    identity: Identity,
    changed: (i64, i64),
    len: u64,
}

fn stamp(file: &File) -> Result<Stamp, Error> {
    let metadata = file.metadata()?;
    Ok(Stamp {
        identity: access::identity(file)?,
        changed: changed(&metadata),
        len: metadata.len(),
    })
}

#[cfg(unix)]
fn changed(metadata: &Metadata) -> (i64, i64) {
    use std::os::unix::fs::MetadataExt;
    (metadata.ctime(), metadata.ctime_nsec())
}

/// When it was last written. What Windows notes beside a program it checked
/// counts as a change of it too, but not as this.
#[cfg(windows)]
fn changed(metadata: &Metadata) -> (i64, i64) {
    use std::os::windows::fs::MetadataExt;
    (metadata.last_write_time().cast_signed(), 0)
}

/// A verified installation held against activation and removal until the
/// shadow child exits. Never resolve the executable through PATH.
pub struct ShadowRuntime {
    _lock: FileLock,
    tools: File,
    directory: PathBuf,
    /// Each of the PROGRAMS as it was when its bytes were checked.
    programs: Vec<(PathBuf, Stamp)>,
}

impl ShadowRuntime {
    /// Resolve the server-owned pinned release without probing a user CLI.
    pub async fn acquire(base: &Path) -> Result<Self, Error> {
        let target = Target::current().ok_or(Error::Manifest)?;
        let release = Release::pinned(target);
        let manifest = pinned(&release)?;
        let installation = Installation::new(base, target);
        blocking(move || Self::verify(&installation.directory, &release, &manifest)).await
    }

    pub(super) fn verify(
        root: &Path,
        release: &Release,
        manifest: &[(u64, &str); PROGRAMS.len()],
    ) -> Result<Self, Error> {
        let folder = root.parent().ok_or(Error::Record)?;
        for path in [folder, root] {
            trusted(path, true)?;
        }
        let tools = access::open(folder)?;
        let lock = FileLock::shared(file_lock::of_folder(folder)?).map_err(|_| Error::InUse)?;
        let active: Active = read_record(&root.join("active.json"))?;
        if active.version != release.version() {
            return Err(Error::Integrity);
        }
        verify_existing(root, release)?;
        let directory = root.join(release.version());
        let mut programs = Vec::new();
        for ((parent, name), (len, expected)) in PROGRAMS.iter().zip(manifest) {
            let name = release.target().executable(name);
            let path = directory.join(parent).join(name);
            let before = trusted(&path, false)?;
            if before.len != *len {
                return Err(Error::Integrity);
            }
            let mut file = File::open(&path)?;
            let mut digest = Context::new(&SHA256);
            let mut buf = vec![0; 128 * 1024];
            let mut reader = (&mut file).take(*len + 1);
            loop {
                let n = reader.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                digest.update(&buf[..n]);
            }
            let hex: String = digest
                .finish()
                .as_ref()
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect();
            if hex != *expected || stamp(&file)? != before {
                return Err(Error::Integrity);
            }
            programs.push((path, before));
        }
        let runtime = Self {
            _lock: lock,
            tools,
            directory,
            programs,
        };
        runtime.command()?;
        Ok(runtime)
    }

    /// Recheck identity immediately before and after spawning. The server's
    /// own OS account and ancestors of its private base must be trusted.
    pub fn command(&self) -> Result<PathBuf, Error> {
        let root = self.directory.parent().ok_or(Error::Record)?;
        let tools = root.parent().ok_or(Error::Record)?;
        if trusted(tools, true)? != stamp(&self.tools)? {
            return Err(Error::Integrity);
        }
        for path in [
            root.to_owned(),
            self.directory.clone(),
            self.directory.join("bin"),
            self.directory.join("codex-path"),
        ] {
            trusted(&path, true)?;
        }
        for (path, expected) in &self.programs {
            if trusted(path, false)? != *expected {
                return Err(Error::Integrity);
            }
        }
        let (codex, _) = self.programs.first().ok_or(Error::Incomplete)?;
        Ok(codex.clone())
    }
}

/// Owned by this user, writable by no one else, and a folder or a file that
/// runs with a single link, as `dir` says.
fn trusted(path: &Path, dir: bool) -> Result<Stamp, Error> {
    let file = access::open(path)?;
    let metadata = file.metadata()?;
    let expected = if dir {
        metadata.is_dir()
    } else {
        runnable(&metadata) && access::names(&file)? == 1
    };
    if !expected || !access::is_users_own(&file)? {
        return Err(Error::Integrity);
    }
    stamp(&file)
}
