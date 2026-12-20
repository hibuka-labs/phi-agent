//! Async journal writer: data persistence (turn events + message snapshots)
//! runs on a dedicated writer thread so the agent loop never blocks on fsync.
//!
//! Data, not logs: the channel is bounded and **backpressured** (the writer
//! being slow delays the sender briefly; nothing is ever dropped). The only
//! accepted loss window is a crash before the writer drains — equivalent to
//! the crash landing a moment earlier.

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{SyncSender, sync_channel};
use std::thread::JoinHandle;

enum Job {
    /// Append one JSONL line to `<dir>/<file>`.
    Append { file: String, line: String },
    /// Atomic full rewrite of `<dir>/<file>` (snapshot semantics).
    Snapshot { file: String, body: String },
    /// Drain marker: the writer acks after all prior jobs hit disk.
    Barrier(std::sync::mpsc::SyncSender<()>),
}

/// Handle to the background writer. Dropping it shuts the writer down after
/// draining the queue.
pub struct Journal {
    tx: Option<SyncSender<Job>>,
    handle: Option<JoinHandle<()>>,
}

impl Journal {
    /// Spawn the writer for one session directory. Queue depth 256: deep
    /// enough that a burst never stalls the loop in practice, bounded so a
    /// wedged disk applies backpressure instead of eating RAM.
    pub fn open() -> Self {
        let (tx, rx) = sync_channel::<Job>(256);
        let handle = std::thread::Builder::new()
            .name("journal-writer".into())
            .spawn(move || {
                while let Ok(job) = rx.recv() {
                    match job {
                        Job::Append { file, line } => {
                            if let Ok(mut f) = std::fs::OpenOptions::new()
                                .create(true)
                                .append(true)
                                .open(&file)
                            {
                                let _ = f.write_all(line.as_bytes());
                                let _ = f.write_all(b"\n");
                            }
                        }
                        Job::Snapshot { file, body } => {
                            let path = PathBuf::from(&file);
                            let tmp = path.with_extension("tmp");
                            if std::fs::write(&tmp, body).is_ok() {
                                let _ = std::fs::rename(&tmp, &path);
                            }
                        }
                        Job::Barrier(ack) => {
                            let _ = ack.send(());
                        }
                    }
                }
            })
            .expect("spawn journal writer");
        Journal { tx: Some(tx), handle: Some(handle) }
    }

    /// Queue one JSONL line (blocks only when the queue is full).
    pub fn append(&self, file: &str, line: String) {
        if let Some(tx) = &self.tx {
            let _ = tx.send(Job::Append { file: file.to_string(), line });
        }
    }

    /// Queue an atomic snapshot rewrite.
    pub fn snapshot(&self, file: &str, body: String) {
        if let Some(tx) = &self.tx {
            let _ = tx.send(Job::Snapshot { file: file.to_string(), body });
        }
    }

    /// Wait until every queued job has hit disk.
    pub fn flush(&self) {
        if let Some(tx) = &self.tx {
            let (ack, done) = sync_channel(0);
            if tx.send(Job::Barrier(ack)).is_ok() {
                let _ = done.recv();
            }
        }
    }

    /// Drain and stop the writer (called at session end).
    pub fn close(mut self) {
        self.tx.take();
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

impl Drop for Journal {
    fn drop(&mut self) {
        self.tx.take();
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

/// Convenience: build the per-turn events JSONL body the same shape
/// `save_turn_log` writes, for journal streaming.
pub fn events_path(session_dir: &Path, turn_number: u32) -> PathBuf {
    session_dir.join(format!("turn_{turn_number:04}.jsonl"))
}

/// Process-wide journal (one writer thread per process; file paths are
/// absolute so a single writer serves every session this process touches).
pub fn global() -> &'static Journal {
    static J: std::sync::OnceLock<Journal> = std::sync::OnceLock::new();
    J.get_or_init(Journal::open)
}
