//! One local decoder process per Android encoder configuration. The hub
//! supplies only video bytes. It cannot choose the program or its arguments.
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::process::{ChildStdin, ChildStdout, Command};
use tokio::sync::oneshot;

use super::Problem;
use crate::device::decoder_config;

/// Enough for a 4K screen, including a phone turned on its side.
const MAX_PIXELS: u32 = 4096 * 2160;
const HEADER: usize = 54;
const DEADLINE: Duration = Duration::from_secs(5);

pub struct Frame {
    pub width: u32,
    pub height: u32,
    /// Top-down BGRA for GPUI. Opaque, so no premultiplication is needed.
    pub pixels: Vec<u8>,
}

fn executable() -> Option<PathBuf> {
    let name = format!("ffmpeg{}", std::env::consts::EXE_SUFFIX);
    let configured = std::env::var_os("SERVE_EMU_FFMPEG").filter(|s| !s.is_empty());
    let path = std::env::var_os("PATH").unwrap_or_default();
    find(
        configured.as_deref().map(Path::new),
        std::env::split_paths(&path),
        &name,
    )
}

fn find(
    configured: Option<&Path>,
    dirs: impl Iterator<Item = PathBuf>,
    name: &str,
) -> Option<PathBuf> {
    // Never let a relative PATH entry or Windows' current-directory search
    // select a program from an open project.
    let valid = |path: &Path| path.is_absolute() && path.is_file() && executable_file(path);
    if let Some(path) = configured {
        return valid(path).then(|| path.to_owned());
    }
    dirs.map(|dir| dir.join(name)).find(|path| valid(path))
}

#[cfg(unix)]
fn executable_file(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt as _;
    path.metadata()
        .is_ok_and(|m| m.permissions().mode() & 0o111 != 0)
}

#[cfg(windows)]
fn executable_file(path: &Path) -> bool {
    path.extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
}

pub(super) struct Decoder {
    stdin: ChildStdin,
    stdout: ChildStdout,
    _stop: oneshot::Sender<()>,
    packet: Vec<u8>,
}

impl Decoder {
    pub(super) async fn new(description: &[u8]) -> Result<Self, Problem> {
        let path = tokio::task::spawn_blocking(executable)
            .await
            .ok()
            .flatten()
            .ok_or(Problem::Missing)?;
        let config = decoder_config(description).ok_or(Problem::Decoder)?;
        let mut packet = Vec::new();
        for unit in config.sps.iter().chain(&config.pps) {
            nal(&mut packet, unit);
        }
        let mut command = Command::new(path);
        #[cfg(windows)]
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        // BMP carries the decoded dimensions with each picture. Flip the
        // rows so its bottom-up storage gives GPUI the first row first.
        let mut child = command
            .args([
                "-nostdin",
                "-loglevel",
                "error",
                "-protocol_whitelist",
                "pipe",
                "-probesize",
                "32",
                "-analyzeduration",
                "1",
                "-threads",
                "1",
                "-flags",
                "low_delay",
                "-max_pixels",
                &MAX_PIXELS.to_string(),
                "-f",
                "h264",
                "-i",
                "pipe:0",
                "-an",
                "-threads",
                "1",
                "-vf",
                "vflip",
                "-pix_fmt",
                "bgra",
                "-c:v",
                "bmp",
                "-f",
                "image2pipe",
                "-flush_packets",
                "1",
                "pipe:1",
            ])
            .env_clear()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .map_err(|_| Problem::Missing)?;
        let stdin = child.stdin.take().ok_or(Problem::Decoder)?;
        let stdout = child.stdout.take().ok_or(Problem::Decoder)?;
        let (stop, stopped) = oneshot::channel();
        // The socket task can be cancelled in the middle of a read. Reap
        // the decoder separately even then, and on every change of size.
        tokio::spawn(async move {
            tokio::select! {
                _ = child.wait() => {}
                _ = stopped => {
                    let _ = tokio::time::timeout(DEADLINE,child.kill()).await;
                }
            }
        });
        Ok(Self {
            stdin,
            stdout,
            _stop: stop,
            packet,
        })
    }

    pub(super) async fn decode(&mut self, mut bytes: &[u8]) -> Result<Option<Frame>, Problem> {
        // AnnexbFeed normalizes all length fields to four bytes.
        while let Some((length, rest)) = bytes.split_first_chunk::<4>() {
            let length = u32::from_be_bytes(*length) as usize;
            let (unit, tail) = rest.split_at_checked(length).ok_or(Problem::Decoder)?;
            nal(&mut self.packet, unit);
            bytes = tail;
        }
        // An access unit delimiter flushes even the last frame of a screen
        // that stops changing. Waiting for another packet would stall input.
        nal(&mut self.packet, &[9, 0xf0]);
        let result = tokio::time::timeout(DEADLINE, self.picture()).await;
        self.packet.clear();
        result.ok().flatten().map(Some).ok_or(Problem::Decoder)
    }

    async fn picture(&mut self) -> Option<Frame> {
        self.stdin.write_all(&self.packet).await.ok()?;
        let output = &mut self.stdout;
        let mut header = [0; HEADER];
        output.read_exact(&mut header).await.ok()?;
        let (width, height, len) = dimensions(&header)?;
        let mut pixels = vec![0; len];
        output.read_exact(&mut pixels).await.ok()?;
        Some(Frame {
            width,
            height,
            pixels,
        })
    }
}

fn nal(packet: &mut Vec<u8>, unit: &[u8]) {
    packet.extend([0, 0, 0, 1]);
    packet.extend(unit);
}

fn dimensions(header: &[u8; HEADER]) -> Option<(u32, u32, usize)> {
    let field = |offset: usize| {
        Some(u32::from_le_bytes(
            header.get(offset..offset + 4)?.try_into().ok()?,
        ))
    };
    let width = field(18)?;
    let height = field(22)?;
    let count = width.checked_mul(height)?;
    if !header.starts_with(b"BM")
        || field(10)? != HEADER as u32
        || field(14)? != 40
        || header[26..30] != [1, 0, 32, 0]
        || field(30)? != 0
        || width > 8192
        || height > 8192
        || count == 0
        || count > MAX_PIXELS
        || field(2)? != HEADER as u32 + 4 * count
    {
        return None;
    }
    Some((width, height, (count * 4) as usize))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checks_the_decoder_layout_and_size_before_allocating() {
        let mut header = [0; HEADER];
        header[..2].copy_from_slice(b"BM");
        header[26..30].copy_from_slice(&[1, 0, 32, 0]);
        for (offset, value) in [(2, 78u32), (10, 54), (14, 40), (18, 3), (22, 2)] {
            header[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
        }
        assert_eq!(dimensions(&header), Some((3, 2, 24)));
        for offset in [0, 2, 10, 14, 18, 22, 26, 28, 30] {
            let mut broken = header;
            broken[offset] ^= 1;
            assert!(dimensions(&broken).is_none());
        }
        for width in [0, MAX_PIXELS, u32::MAX] {
            header[18..22].copy_from_slice(&width.to_le_bytes());
            assert!(dimensions(&header).is_none());
        }
    }

    #[test]
    fn the_project_cannot_supply_the_decoder() {
        let relative = Path::new("ffmpeg");
        assert_eq!(find(Some(relative), std::iter::empty(), "ffmpeg"), None);
        assert_eq!(
            find(
                None,
                [PathBuf::from("."), PathBuf::new()].into_iter(),
                "ffmpeg"
            ),
            None
        );
    }
}
