//! The operating system PTY behind a terminal session.

use std::ffi::OsString;
use std::io::{Read, Write};
use std::path::Path;

use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};

use crate::viewers::Grid;

fn size(grid: Grid) -> PtySize {
    PtySize {
        cols: grid.cols,
        rows: grid.rows,
        pixel_width: 0,
        pixel_height: 0,
    }
}

/// Handles belonging to one shell. The session owns the child until it exits and independently
/// reads output and writes input from the master side of the PTY.
pub struct Pty {
    pub master: Box<dyn MasterPty + Send>,
    pub reader: Box<dyn Read + Send>,
    pub writer: Box<dyn Write + Send>,
    pub child: Box<dyn Child + Send + Sync>,
}

impl Pty {
    pub fn spawn(
        executable: &Path,
        args: &[OsString],
        cwd: &Path,
        env: &[(OsString, OsString)],
        grid: Grid,
    ) -> anyhow::Result<Self> {
        let pair = native_pty_system().openpty(size(grid))?;
        let reader = pair.master.try_clone_reader()?;
        let writer = pair.master.take_writer()?;
        let mut command = CommandBuilder::new(executable);
        command.args(args);
        command.cwd(cwd);
        command.env_clear();
        for (key, value) in env {
            command.env(key, value);
        }
        let child = pair.slave.spawn_command(command)?;
        drop(pair.slave);
        Ok(Self {
            master: pair.master,
            reader,
            writer,
            child,
        })
    }

    pub fn resize(&self, grid: Grid) -> anyhow::Result<()> {
        self.master.resize(size(grid))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn shell_uses_the_requested_grid_and_environment() {
        let cwd = std::env::current_dir().unwrap();
        let mut pty = Pty::spawn(
            Path::new("/bin/sh"),
            &[
                "-c".into(),
                "printf '%s ' \"$TERN_PTY_TEST\"; stty size".into(),
            ],
            &cwd,
            &[
                ("TERN_PTY_TEST".into(), "scratch".into()),
                ("PATH".into(), "/usr/bin:/bin".into()),
            ],
            Grid { cols: 80, rows: 24 },
        )
        .unwrap();
        let mut bytes = [0; 15];
        pty.reader.read_exact(&mut bytes).unwrap();
        assert_eq!(&bytes, b"scratch 24 80\r\n");
        assert!(pty.child.wait().unwrap().success());
    }
}
