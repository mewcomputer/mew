//! Framework-independent interactive PTY ownership for native clients.

pub mod grid;

pub use portable_pty::ChildKiller;

use anyhow::{Context, Result};
use portable_pty::{native_pty_system, Child, CommandBuilder, MasterPty, PtySize};
use std::io::{Read, Write};
use std::path::Path;

const DEFAULT_ROWS: u16 = 24;
const DEFAULT_COLS: u16 = 80;

/// A live interactive shell attached to a pseudo-terminal.
pub struct PtySession {
    master: Box<dyn MasterPty + Send>,
    child: Box<dyn Child + Send + Sync>,
}

impl PtySession {
    /// Start the user's shell in `cwd`, inheriting the current environment.
    pub fn spawn(cwd: &Path) -> Result<Self> {
        Self::spawn_with_size(cwd, DEFAULT_ROWS, DEFAULT_COLS, 0, 0)
    }

    /// Start the user's shell in `cwd` with explicit initial cell and pixel dimensions.
    pub fn spawn_with_size(
        cwd: &Path,
        rows: u16,
        cols: u16,
        pixel_width: u16,
        pixel_height: u16,
    ) -> Result<Self> {
        let pty_system = native_pty_system();
        let pair = pty_system
            .openpty(PtySize {
                rows: rows.max(1),
                cols: cols.max(1),
                pixel_width,
                pixel_height,
            })
            .context("open pseudo-terminal")?;

        let shell = std::env::var("SHELL").unwrap_or_else(|_| "sh".into());
        let mut command = CommandBuilder::new(&shell);
        #[cfg(unix)]
        if supports_login_flag(&shell) {
            command.arg("-l");
        }
        command.cwd(cwd);
        command.env("TERM", "xterm-256color");
        command.env("COLORTERM", "truecolor");
        if std::env::var_os("LANG").is_none()
            && std::env::var_os("LC_ALL").is_none()
            && std::env::var_os("LC_CTYPE").is_none()
        {
            #[cfg(target_os = "macos")]
            command.env("LC_CTYPE", "UTF-8");
            #[cfg(not(target_os = "macos"))]
            command.env("LANG", "C.UTF-8");
        }
        let child = pair
            .slave
            .spawn_command(command)
            .context("spawn interactive shell")?;
        drop(pair.slave);

        Ok(Self {
            master: pair.master,
            child,
        })
    }

    /// Create an owned reader for bytes emitted by the shell.
    pub fn reader(&self) -> Result<Box<dyn Read + Send>> {
        self.master
            .try_clone_reader()
            .context("clone pseudo-terminal reader")
    }

    /// Take the terminal writer. A session has one writer for shell input.
    pub fn writer(&self) -> Result<Box<dyn Write + Send>> {
        self.master
            .take_writer()
            .context("take pseudo-terminal writer")
    }

    /// Resize the terminal grid, preserving the PTY rather than restarting it.
    pub fn resize(&self, rows: u16, cols: u16) -> Result<()> {
        self.resize_with_pixels(rows, cols, 0, 0)
    }

    /// Resize the terminal grid with optional pixel dimensions for `TIOCGWINSZ`.
    pub fn resize_with_pixels(
        &self,
        rows: u16,
        cols: u16,
        pixel_width: u16,
        pixel_height: u16,
    ) -> Result<()> {
        self.master
            .resize(PtySize {
                rows: rows.max(1),
                cols: cols.max(1),
                pixel_width,
                pixel_height,
            })
            .context("resize pseudo-terminal")
    }

    /// Return a cloneable handle that can terminate the child process from another thread.
    pub fn killer(&self) -> Box<dyn portable_pty::ChildKiller + Send + Sync> {
        self.child.clone_killer()
    }

    /// Ask the child process to terminate.
    pub fn kill(&mut self) -> Result<()> {
        self.child.kill().context("kill pseudo-terminal child")
    }

    /// Wait for the child process and return its exit status.
    pub fn wait(&mut self) -> Result<portable_pty::ExitStatus> {
        self.child.wait().context("wait for pseudo-terminal child")
    }
}

#[cfg(unix)]
fn supports_login_flag(shell: &str) -> bool {
    matches!(
        Path::new(shell).file_name().and_then(|name| name.to_str()),
        Some("zsh" | "bash" | "fish" | "ksh" | "mksh" | "sh")
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use tempfile::tempdir;

    #[cfg(unix)]
    #[test]
    fn supports_login_flag_matches_posix_and_fish_shells() {
        assert!(supports_login_flag("/bin/zsh"));
        assert!(supports_login_flag("bash"));
        assert!(supports_login_flag("/opt/homebrew/bin/fish"));
        assert!(supports_login_flag("/bin/sh"));
        assert!(!supports_login_flag("/usr/local/bin/nu"));
        assert!(!supports_login_flag("pwsh"));
    }

    #[test]
    fn spawns_shell_reads_output_and_accepts_input() {
        let directory = tempdir().unwrap();
        let mut session = PtySession::spawn(directory.path()).unwrap();
        let mut reader = session.reader().unwrap();
        let mut writer = session.writer().unwrap();
        writer.write_all(b"printf 'mew-pty\\n'; exit\n").unwrap();
        writer.flush().unwrap();

        let mut output = String::new();
        reader.read_to_string(&mut output).unwrap();
        let status = session.wait().unwrap();
        assert!(status.success());
        assert!(output.contains("mew-pty"), "output was {output:?}");
    }

    #[test]
    fn resize_clamps_zero_dimensions() {
        let directory = tempdir().unwrap();
        let mut session = PtySession::spawn(directory.path()).unwrap();
        session.resize(0, 0).unwrap();
        session.kill().unwrap();
        let _ = session.wait();
    }

    #[cfg(unix)]
    #[test]
    fn spawn_with_size_sets_initial_geometry_and_truecolor_env() {
        let directory = tempdir().unwrap();
        let mut session = PtySession::spawn_with_size(directory.path(), 42, 118, 944, 756).unwrap();
        let mut reader = session.reader().unwrap();
        let mut writer = session.writer().unwrap();
        writer
            .write_all(b"printf 'COLOR=%s SIZE=' \"$COLORTERM\"; stty size; exit\n")
            .unwrap();
        writer.flush().unwrap();

        let mut output = String::new();
        reader.read_to_string(&mut output).unwrap();
        let status = session.wait().unwrap();
        assert!(status.success());
        assert!(
            output.contains("COLOR=truecolor"),
            "missing COLORTERM=truecolor in {output:?}"
        );
        assert!(
            output.contains("SIZE=42 118"),
            "expected initial stty size 42 118 in {output:?}"
        );
    }
}
