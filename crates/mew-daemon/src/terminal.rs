//! Daemon-owned interactive terminal sessions.
//!
//! The PTY itself is synchronous, so this module keeps process ownership on a
//! worker thread and exposes a small command/event boundary to the async
//! WebSocket handler. `TerminalManager` owns live PTYs across client
//! disconnects and keeps a bounded replay buffer per terminal so reconnecting
//! clients resume where they left off.

use anyhow::{bail, Context, Result};
use mew_protocol::TerminalInfo;
use mew_pty::PtySession;
use std::collections::{HashMap, VecDeque};
use std::io::{Read, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender, TrySendError};
use std::sync::{Arc, Mutex};
use std::thread;
use tokio::sync::broadcast;

const COMMAND_QUEUE_CAP: usize = 128;
const EVENT_QUEUE_CAP: usize = 128;
const BROADCAST_CAP: usize = 256;
pub const MAX_LIVE_TERMINALS: usize = 16;
pub const REPLAY_BUFFER_CAP: usize = 128 * 1024;

#[derive(Debug, Clone)]
pub enum TerminalEvent {
    Output(Vec<u8>),
    Exited(String),
    Failed(String),
}

enum WorkerMessage {
    Input(Vec<u8>),
    Resize {
        rows: u16,
        cols: u16,
        pixel_width: u16,
        pixel_height: u16,
    },
    Close,
    PtyEof,
}

type SharedKiller = Arc<Mutex<Option<Box<dyn mew_pty::ChildKiller + Send + Sync>>>>;

/// A handle to one daemon-owned shell process.
pub struct TerminalHandle {
    pub id: String,
    command_tx: SyncSender<WorkerMessage>,
    closed: Arc<AtomicBool>,
    killer: SharedKiller,
}

impl TerminalHandle {
    pub fn send_input(&self, bytes: Vec<u8>) -> Result<()> {
        self.command_tx
            .try_send(WorkerMessage::Input(bytes))
            .map_err(|err| match err {
                TrySendError::Full(_) => anyhow::anyhow!("terminal input queue is full"),
                TrySendError::Disconnected(_) => anyhow::anyhow!("terminal worker is closed"),
            })
    }

    pub fn resize(&self, rows: u16, cols: u16) -> Result<()> {
        self.resize_with_pixels(rows, cols, 0, 0)
    }

    pub fn resize_with_pixels(
        &self,
        rows: u16,
        cols: u16,
        pixel_width: u16,
        pixel_height: u16,
    ) -> Result<()> {
        self.command_tx
            .try_send(WorkerMessage::Resize {
                rows,
                cols,
                pixel_width,
                pixel_height,
            })
            .map_err(|err| match err {
                TrySendError::Full(_) => anyhow::anyhow!("terminal command queue is full"),
                TrySendError::Disconnected(_) => anyhow::anyhow!("terminal worker is closed"),
            })
    }

    pub fn close(&self) {
        self.closed.store(true, Ordering::Release);
        let _ = self.command_tx.try_send(WorkerMessage::Close);
        if let Some(killer) = self.killer.lock().expect("terminal killer lock").as_mut() {
            let _ = killer.kill();
        }
    }
}

struct TerminalBufferState {
    rows: u16,
    cols: u16,
    replay: VecDeque<u8>,
    alive: bool,
    exit_status: Option<String>,
}

struct ManagedTerminal {
    id: String,
    cwd: String,
    handle: TerminalHandle,
    state: Mutex<TerminalBufferState>,
    tx: broadcast::Sender<TerminalEvent>,
}

impl ManagedTerminal {
    fn info(&self) -> TerminalInfo {
        let state = self.state.lock().expect("terminal state lock");
        TerminalInfo {
            terminal_id: self.id.clone(),
            cwd: self.cwd.clone(),
            rows: state.rows,
            cols: state.cols,
            alive: state.alive,
            exit_status: state.exit_status.clone(),
        }
    }
}

/// Daemon-wide registry of persistent interactive terminals.
#[derive(Default)]
pub struct TerminalManager {
    terminals: Mutex<HashMap<String, Arc<ManagedTerminal>>>,
}

impl TerminalManager {
    pub fn new() -> Self {
        Self::default()
    }

    /// Spawn a new shell owned by this manager and return its initial metadata
    /// plus a live broadcast receiver.
    pub fn spawn(
        &self,
        cwd: &Path,
        rows: u16,
        cols: u16,
        pixel_width: u16,
        pixel_height: u16,
    ) -> Result<(TerminalInfo, broadcast::Receiver<TerminalEvent>)> {
        let rows = rows.max(1);
        let cols = cols.max(1);

        {
            let mut terminals = self.terminals.lock().expect("terminal registry lock");
            terminals.retain(|_, term| term.state.lock().expect("terminal state lock").alive);
            if terminals.len() >= MAX_LIVE_TERMINALS {
                bail!("maximum of {MAX_LIVE_TERMINALS} live terminals reached");
            }
        }

        let (handle, events) = spawn_with_pixels(cwd, rows, cols, pixel_width, pixel_height)?;
        let id = handle.id.clone();
        let (tx, rx) = broadcast::channel(BROADCAST_CAP);
        let managed = Arc::new(ManagedTerminal {
            id: id.clone(),
            cwd: cwd.to_string_lossy().into_owned(),
            handle,
            state: Mutex::new(TerminalBufferState {
                rows,
                cols,
                replay: VecDeque::new(),
                alive: true,
                exit_status: None,
            }),
            tx,
        });

        let info = managed.info();
        let reader_managed = Arc::clone(&managed);
        if let Err(error) = thread::Builder::new()
            .name("mew-daemon-terminal-fanout".into())
            .spawn(move || {
                while let Ok(event) = events.recv() {
                    let mut state = reader_managed.state.lock().expect("terminal state lock");
                    match &event {
                        TerminalEvent::Output(bytes) => {
                            state.replay.extend(bytes.iter().copied());
                            if state.replay.len() > REPLAY_BUFFER_CAP {
                                let excess = state.replay.len() - REPLAY_BUFFER_CAP;
                                state.replay.drain(..excess);
                            }
                        }
                        TerminalEvent::Exited(status) => {
                            state.alive = false;
                            state.exit_status = Some(status.clone());
                            state.replay = VecDeque::new();
                        }
                        TerminalEvent::Failed(_) => {}
                    }
                    // Broadcast while holding `state` so `attach()` subscribing
                    // and snapshotting under the same lock never duplicates or
                    // drops bytes between `replay` and `rx`.
                    let _ = reader_managed.tx.send(event);
                }
            })
        {
            managed.handle.close();
            return Err(error).context("spawn terminal fanout thread");
        }

        {
            let mut terminals = self.terminals.lock().expect("terminal registry lock");
            terminals.retain(|_, term| term.state.lock().expect("terminal state lock").alive);
            if terminals.len() >= MAX_LIVE_TERMINALS {
                drop(terminals);
                managed.handle.close();
                bail!("maximum of {MAX_LIVE_TERMINALS} live terminals reached");
            }
            terminals.insert(id, Arc::clone(&managed));
        }

        Ok((info, rx))
    }

    /// Subscribe to a live terminal and snapshot its replay buffer atomically
    /// with respect to output delivery so no bytes are duplicated or dropped
    /// between replay and live streaming.
    pub fn attach(
        &self,
        terminal_id: &str,
        resize: Option<(u16, u16, u16, u16)>,
    ) -> Result<(TerminalInfo, Vec<u8>, broadcast::Receiver<TerminalEvent>)> {
        let managed = {
            let terminals = self.terminals.lock().expect("terminal registry lock");
            terminals.get(terminal_id).cloned()
        }
        .with_context(|| "terminal is not open")?;

        // Subscribe and snapshot under `managed.state` so any chunk sent by
        // the fanout thread is strictly either in `replay` or in `rx`.
        let (rx, replay) = {
            let state = managed.state.lock().expect("terminal state lock");
            if !state.alive {
                bail!("terminal is not open");
            }
            let rx = managed.tx.subscribe();
            let replay: Vec<u8> = state.replay.iter().copied().collect();
            (rx, replay)
        };

        if let Some((rows, cols, pixel_width, pixel_height)) = resize {
            let rows = rows.max(1);
            let cols = cols.max(1);
            {
                let mut state = managed.state.lock().expect("terminal state lock");
                if !state.alive {
                    bail!("terminal is not open");
                }
                state.rows = rows;
                state.cols = cols;
            }
            managed
                .handle
                .resize_with_pixels(rows, cols, pixel_width, pixel_height)?;
        }

        Ok((managed.info(), replay, rx))
    }

    /// Return metadata for all currently live terminals, sorted by ID.
    pub fn list(&self) -> Vec<TerminalInfo> {
        let mut terminals = self.terminals.lock().expect("terminal registry lock");
        terminals.retain(|_, term| term.state.lock().expect("terminal state lock").alive);
        let mut list: Vec<TerminalInfo> = terminals.values().map(|term| term.info()).collect();
        list.sort_by(|a, b| a.terminal_id.cmp(&b.terminal_id));
        list
    }

    pub fn send_input(&self, terminal_id: &str, bytes: Vec<u8>) -> Result<()> {
        let managed = {
            let terminals = self.terminals.lock().expect("terminal registry lock");
            terminals.get(terminal_id).cloned()
        }
        .with_context(|| "terminal is not open")?;
        if !managed.state.lock().expect("terminal state lock").alive {
            bail!("terminal is not open");
        }
        managed.handle.send_input(bytes)
    }

    pub fn resize(
        &self,
        terminal_id: &str,
        rows: u16,
        cols: u16,
        pixel_width: u16,
        pixel_height: u16,
    ) -> Result<()> {
        let rows = rows.max(1);
        let cols = cols.max(1);
        let managed = {
            let terminals = self.terminals.lock().expect("terminal registry lock");
            terminals.get(terminal_id).cloned()
        }
        .with_context(|| "terminal is not open")?;
        {
            let mut state = managed.state.lock().expect("terminal state lock");
            if !state.alive {
                bail!("terminal is not open");
            }
            state.rows = rows;
            state.cols = cols;
        }
        managed
            .handle
            .resize_with_pixels(rows, cols, pixel_width, pixel_height)
    }

    /// Remove and terminate a managed terminal. Returns `true` if it existed.
    pub fn close(&self, terminal_id: &str) -> bool {
        let removed = {
            let mut terminals = self.terminals.lock().expect("terminal registry lock");
            terminals.remove(terminal_id)
        };
        if let Some(managed) = removed {
            managed.handle.close();
            true
        } else {
            false
        }
    }

    /// Terminate all managed terminals (used on daemon shutdown).
    pub fn close_all(&self) {
        let all: Vec<Arc<ManagedTerminal>> = {
            let mut terminals = self.terminals.lock().expect("terminal registry lock");
            terminals.drain().map(|(_, term)| term).collect()
        };
        for managed in all {
            managed.handle.close();
        }
    }
}

/// Strip historical terminal query sequences (DA1, DA2, DSR) from a replay
/// buffer so re-attaching a client does not send stale query replies to the PTY.
pub fn strip_terminal_queries(input: &[u8]) -> Vec<u8> {
    const QUERIES: &[&[u8]] = &[
        b"\x1b[c",
        b"\x1b[0c",
        b"\x1b[>c",
        b"\x1b[>0c",
        b"\x1b[5n",
        b"\x1b[6n",
    ];
    let mut out = Vec::with_capacity(input.len());
    let mut i = 0;
    while i < input.len() {
        if input[i] == 0x1b && input.get(i + 1) == Some(&b'[') {
            if let Some(q) = QUERIES.iter().find(|q| input[i..].starts_with(q)) {
                i += q.len();
                continue;
            }
        }
        out.push(input[i]);
        i += 1;
    }
    out
}

/// Spawn a shell in `cwd`, returning its command handle and raw output events.
pub fn spawn(
    cwd: &Path,
    rows: u16,
    cols: u16,
) -> Result<(TerminalHandle, Receiver<TerminalEvent>)> {
    spawn_with_pixels(cwd, rows, cols, 0, 0)
}

/// Spawn a shell in `cwd` with explicit cell and pixel geometry.
pub fn spawn_with_pixels(
    cwd: &Path,
    rows: u16,
    cols: u16,
    pixel_width: u16,
    pixel_height: u16,
) -> Result<(TerminalHandle, Receiver<TerminalEvent>)> {
    let id = ulid::Ulid::new().to_string();
    let (command_tx, command_rx) = mpsc::sync_channel(COMMAND_QUEUE_CAP);
    let (event_tx, event_rx) = mpsc::sync_channel(EVENT_QUEUE_CAP);
    let reader_tx = command_tx.clone();
    let closed = Arc::new(AtomicBool::new(false));
    let killer: SharedKiller = Arc::new(Mutex::new(None));
    let worker_closed = Arc::clone(&closed);
    let worker_killer = Arc::clone(&killer);
    let cwd = cwd.to_owned();

    thread::Builder::new()
        .name("mew-daemon-terminal".into())
        .spawn(move || {
            run_worker(
                cwd,
                rows,
                cols,
                pixel_width,
                pixel_height,
                command_rx,
                reader_tx,
                event_tx,
                worker_closed,
                worker_killer,
            )
        })
        .context("spawn terminal worker")?;

    Ok((
        TerminalHandle {
            id,
            command_tx,
            closed,
            killer,
        },
        event_rx,
    ))
}

#[allow(clippy::too_many_arguments)]
fn run_worker(
    cwd: impl AsRef<Path>,
    rows: u16,
    cols: u16,
    pixel_width: u16,
    pixel_height: u16,
    worker_rx: Receiver<WorkerMessage>,
    reader_tx: SyncSender<WorkerMessage>,
    event_tx: SyncSender<TerminalEvent>,
    closed: Arc<AtomicBool>,
    killer: SharedKiller,
) {
    let mut session =
        match PtySession::spawn_with_size(cwd.as_ref(), rows, cols, pixel_width, pixel_height) {
            Ok(session) => session,
            Err(error) => {
                let _ = event_tx.send(TerminalEvent::Failed(error.to_string()));
                return;
            }
        };
    *killer.lock().expect("terminal killer lock") = Some(session.killer());
    if closed.load(Ordering::Acquire) {
        let _ = session.kill();
        let status = session
            .wait()
            .map(|status| status.to_string())
            .unwrap_or_else(|_| "exited".into());
        let _ = event_tx.send(TerminalEvent::Exited(status));
        return;
    }

    let mut writer = match session.writer() {
        Ok(writer) => writer,
        Err(error) => {
            let _ = event_tx.send(TerminalEvent::Failed(error.to_string()));
            let _ = session.kill();
            let _ = session.wait();
            return;
        }
    };
    let mut reader = match session.reader() {
        Ok(reader) => reader,
        Err(error) => {
            let _ = event_tx.send(TerminalEvent::Failed(error.to_string()));
            let _ = session.kill();
            let _ = session.wait();
            return;
        }
    };

    let reader_event_tx = event_tx.clone();
    if thread::Builder::new()
        .name("mew-daemon-terminal-reader".into())
        .spawn(move || {
            let mut buffer = [0_u8; 8192];
            loop {
                match reader.read(&mut buffer) {
                    Ok(0) | Err(_) => {
                        let _ = reader_tx.send(WorkerMessage::PtyEof);
                        break;
                    }
                    Ok(count) => {
                        // Send PTY output directly to `event_tx` so stdout floods
                        // can never fill `command_tx` or block Close/Resize/Input.
                        if reader_event_tx
                            .send(TerminalEvent::Output(buffer[..count].to_vec()))
                            .is_err()
                        {
                            let _ = reader_tx.send(WorkerMessage::Close);
                            break;
                        }
                    }
                }
            }
        })
        .is_err()
    {
        let _ = event_tx.send(TerminalEvent::Failed("spawn terminal reader".into()));
        let _ = session.kill();
        let status = session
            .wait()
            .map(|status| status.to_string())
            .unwrap_or_else(|_| "exited".into());
        let _ = event_tx.send(TerminalEvent::Exited(status));
        return;
    }

    let mut exited = false;
    let mut should_kill = false;
    while !exited {
        match worker_rx.recv() {
            Ok(WorkerMessage::Input(bytes)) => {
                if writer
                    .write_all(&bytes)
                    .and_then(|_| writer.flush())
                    .is_err()
                {
                    let _ =
                        event_tx.send(TerminalEvent::Failed("terminal input stream closed".into()));
                    should_kill = true;
                    break;
                }
            }
            Ok(WorkerMessage::Resize {
                rows,
                cols,
                pixel_width,
                pixel_height,
            }) => {
                if let Err(error) =
                    session.resize_with_pixels(rows, cols, pixel_width, pixel_height)
                {
                    let _ = event_tx.send(TerminalEvent::Failed(error.to_string()));
                }
            }
            Ok(WorkerMessage::PtyEof) => {
                exited = true;
            }
            Ok(WorkerMessage::Close) | Err(_) => {
                should_kill = true;
                exited = true;
            }
        }
    }

    if should_kill {
        let _ = session.kill();
    }
    let status = session
        .wait()
        .map(|status| status.to_string())
        .unwrap_or_else(|_| "exited".into());
    let _ = event_tx.send(TerminalEvent::Exited(status));
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use tempfile::tempdir;

    #[test]
    fn daemon_terminal_round_trips_shell_bytes() {
        let directory = tempdir().unwrap();
        let (terminal, events) = spawn(directory.path(), 24, 80).unwrap();
        terminal
            .send_input(b"printf 'daemon-pty\\n'; exit\n".to_vec())
            .unwrap();

        let mut output = Vec::new();
        loop {
            match events.recv_timeout(Duration::from_secs(3)).unwrap() {
                TerminalEvent::Output(bytes) => output.extend(bytes),
                TerminalEvent::Exited(_) => break,
                TerminalEvent::Failed(error) => panic!("terminal failed: {error}"),
            }
        }
        assert!(String::from_utf8_lossy(&output).contains("daemon-pty"));
    }

    #[test]
    fn daemon_terminal_resize_and_close_are_safe() {
        let directory = tempdir().unwrap();
        let (terminal, events) = spawn(directory.path(), 0, 0).unwrap();
        terminal.resize(0, 0).unwrap();
        terminal.close();

        loop {
            match events.recv_timeout(Duration::from_secs(3)).unwrap() {
                TerminalEvent::Exited(_) => break,
                TerminalEvent::Output(_) => {}
                TerminalEvent::Failed(error) => panic!("terminal failed: {error}"),
            }
        }
    }

    #[test]
    fn terminal_manager_replays_output_after_detach_and_lists_live() {
        let directory = tempdir().unwrap();
        let manager = TerminalManager::new();
        let (info, mut rx) = manager.spawn(directory.path(), 24, 80, 0, 0).unwrap();
        assert_eq!(manager.list().len(), 1);

        manager
            .send_input(&info.terminal_id, b"printf 'before-detach\\n'\n".to_vec())
            .unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        let mut seen = Vec::new();
        while !String::from_utf8_lossy(&seen).contains("before-detach") {
            assert!(
                std::time::Instant::now() < deadline,
                "timed out waiting for marker"
            );
            if let Ok(TerminalEvent::Output(bytes)) = rx.try_recv() {
                seen.extend(bytes);
            } else {
                thread::sleep(Duration::from_millis(10));
            }
        }

        // Drop subscriber (simulating client disconnect) and emit more output.
        drop(rx);
        manager
            .send_input(&info.terminal_id, b"printf 'while-detached\\n'\n".to_vec())
            .unwrap();
        thread::sleep(Duration::from_millis(150));

        let (attached_info, replay, _rx2) = manager
            .attach(&info.terminal_id, Some((32, 100, 800, 640)))
            .unwrap();
        let replay_text = String::from_utf8_lossy(&replay);
        assert!(replay_text.contains("before-detach"));
        assert!(replay_text.contains("while-detached"));
        assert_eq!((attached_info.rows, attached_info.cols), (32, 100));

        assert!(manager.close(&info.terminal_id));
        assert!(manager.list().is_empty());
    }

    #[test]
    fn strip_terminal_queries_removes_da_and_dsr_only() {
        assert_eq!(strip_terminal_queries(b""), b"");
        assert_eq!(strip_terminal_queries(b"plain text"), b"plain text");
        assert_eq!(
            strip_terminal_queries(b"a\x1b[cb\x1b[0cc\x1b[>cd\x1b[>0ce\x1b[5nf\x1b[6ng"),
            b"abcdefg"
        );
        assert_eq!(
            strip_terminal_queries(b"\x1b[0mhello\x1b[1c\x1b[?25h\x1b"),
            b"\x1b[0mhello\x1b[1c\x1b[?25h\x1b"
        );
        assert_eq!(strip_terminal_queries(b"\x1b[\x1b[0c"), b"\x1b[");
    }

    #[test]
    fn close_terminates_noisy_pty_without_blocking_control_channel() {
        let directory = tempdir().unwrap();
        let (terminal, events) = spawn(directory.path(), 24, 80).unwrap();
        terminal
            .send_input(
                b"while true; do printf '0123456789abcdef0123456789abcdef\\n'; done\n".to_vec(),
            )
            .unwrap();
        // Wait until stdout is actively flooding before issuing Close.
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        loop {
            assert!(
                std::time::Instant::now() < deadline,
                "timed out waiting for noisy output"
            );
            if let Ok(TerminalEvent::Output(bytes)) =
                events.recv_timeout(Duration::from_millis(200))
            {
                if !bytes.is_empty() {
                    break;
                }
            }
        }
        terminal.close();
        let close_deadline = std::time::Instant::now() + Duration::from_secs(3);
        loop {
            assert!(
                std::time::Instant::now() < close_deadline,
                "noisy PTY did not exit promptly after close()"
            );
            match events.recv_timeout(Duration::from_millis(200)) {
                Ok(TerminalEvent::Exited(_)) => break,
                Ok(TerminalEvent::Output(_)) | Err(mpsc::RecvTimeoutError::Timeout) => {}
                Ok(TerminalEvent::Failed(error)) => panic!("terminal failed: {error}"),
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
    }
}
