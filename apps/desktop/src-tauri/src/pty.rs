//! Cross-platform interactive PTY manager for Tokion Code Desktop (`xterm.js` backend).
//!
//! Security & concurrency:
//! - Each PTY has its own `Mutex` for writer, master, and child so a blocked write never stalls other PTYs or `kill`/`resize`.
//! - Reader threads hold a `Weak` reference to the session map so `Drop` / shutdown can always proceed cleanly.
//! - Base64 payload size is checked before decoding.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::Path;
use std::sync::{Arc, Mutex, Weak};

use base64::{engine::general_purpose::STANDARD as B64, Engine as _};
use portable_pty::{native_pty_system, Child, CommandBuilder, MasterPty, PtySize};
use serde::Serialize;
use tauri::{AppHandle, Emitter};
use uuid::Uuid;

pub const MAX_PTYS: usize = 4;
pub const MAX_PTY_WRITE_BYTES: usize = 64 * 1024;
/// Base64 encoding of 64 KiB + small margin (checked BEFORE decode to prevent OOM).
pub const MAX_PTY_WRITE_B64_LEN: usize = 87_400;

#[derive(Debug, Clone, Serialize)]
pub struct PtyOutputEvent {
    pub pty_id: String,
    pub data_b64: String,
    pub exited: bool,
}

struct PtySession {
    master: Mutex<Box<dyn MasterPty + Send>>,
    writer: Mutex<Box<dyn Write + Send>>,
    child: Mutex<Box<dyn Child + Send>>,
}

impl PtySession {
    fn kill_and_wait(&self) {
        if let Ok(mut c) = self.child.lock() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

#[derive(Clone, Default)]
pub struct PtyManager {
    sessions: Arc<Mutex<HashMap<String, Arc<PtySession>>>>,
}

impl PtyManager {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn spawn(
        &self,
        app: AppHandle,
        cwd: &Path,
        cols: u16,
        rows: u16,
    ) -> Result<String, String> {
        {
            let guard = self
                .sessions
                .lock()
                .map_err(|_| "PTY manager lock poisoned".to_string())?;
            if guard.len() >= MAX_PTYS {
                return Err(format!(
                    "Maximum interactive terminals reached ({MAX_PTYS}); close one first"
                ));
            }
        }

        let cols = cols.clamp(20, 300);
        let rows = rows.clamp(5, 120);
        let pty_system = native_pty_system();
        let pair = pty_system
            .openpty(PtySize {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|e| format!("Failed to open PTY: {e}"))?;

        #[cfg(unix)]
        let mut cmd = {
            let shell = std::env::var("SHELL")
                .ok()
                .filter(|s| !s.trim().is_empty() && Path::new(s).is_file())
                .unwrap_or_else(|| "/bin/sh".to_string());
            let mut c = CommandBuilder::new(shell);
            c.arg("-i");
            c
        };
        #[cfg(windows)]
        let mut cmd = {
            let mut c = CommandBuilder::new("powershell.exe");
            c.arg("-NoLogo");
            c
        };
        cmd.cwd(cwd);
        cmd.env("TERM", "xterm-256color");
        cmd.env("COLORTERM", "truecolor");

        let child = pair
            .slave
            .spawn_command(cmd)
            .map_err(|e| format!("Failed to spawn shell in PTY: {e}"))?;
        drop(pair.slave);

        let mut reader = pair
            .master
            .try_clone_reader()
            .map_err(|e| format!("Failed to clone PTY reader: {e}"))?;
        let writer = pair
            .master
            .take_writer()
            .map_err(|e| format!("Failed to take PTY writer: {e}"))?;

        let pty_id = format!("pty_{}", Uuid::new_v4().simple());
        let sess = Arc::new(PtySession {
            master: Mutex::new(pair.master),
            writer: Mutex::new(writer),
            child: Mutex::new(child),
        });

        {
            let mut guard = self
                .sessions
                .lock()
                .map_err(|_| "PTY manager lock poisoned".to_string())?;
            if guard.len() >= MAX_PTYS {
                drop(guard);
                sess.kill_and_wait();
                return Err(format!(
                    "Maximum interactive terminals reached ({MAX_PTYS}); close one first"
                ));
            }
            guard.insert(pty_id.clone(), Arc::clone(&sess));
        }

        let sessions_weak: Weak<Mutex<HashMap<String, Arc<PtySession>>>> =
            Arc::downgrade(&self.sessions);
        let id_ev = pty_id.clone();
        if let Err(e) = std::thread::Builder::new()
            .name(format!("pty-read-{}", &id_ev[..id_ev.len().min(12)]))
            .spawn(move || {
                let mut buf = [0u8; 4096];
                loop {
                    match reader.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            let _ = app.emit(
                                "tokion://pty",
                                &PtyOutputEvent {
                                    pty_id: id_ev.clone(),
                                    data_b64: B64.encode(&buf[..n]),
                                    exited: false,
                                },
                            );
                        }
                    }
                }
                if let Some(arc) = sessions_weak.upgrade() {
                    let removed = arc.lock().ok().and_then(|mut map| map.remove(&id_ev));
                    if let Some(s) = removed {
                        s.kill_and_wait();
                    }
                }
                let _ = app.emit(
                    "tokion://pty",
                    &PtyOutputEvent {
                        pty_id: id_ev,
                        data_b64: String::new(),
                        exited: true,
                    },
                );
            })
        {
            // Rollback registration & kill child cleanly if reader thread cannot spawn.
            if let Ok(mut guard) = self.sessions.lock() {
                guard.remove(&pty_id);
            }
            sess.kill_and_wait();
            return Err(format!("Failed to start PTY reader thread: {e}"));
        }

        Ok(pty_id)
    }

    pub fn write(&self, pty_id: &str, data_b64: &str) -> Result<(), String> {
        if data_b64.len() > MAX_PTY_WRITE_B64_LEN {
            return Err("PTY write payload exceeds 64 KiB".into());
        }
        let bytes = B64
            .decode(data_b64)
            .map_err(|e| format!("Invalid PTY base64 input: {e}"))?;
        if bytes.len() > MAX_PTY_WRITE_BYTES {
            return Err("PTY write payload exceeds 64 KiB".into());
        }
        // Release global map lock BEFORE performing potentially blocking write_all.
        let sess = self
            .sessions
            .lock()
            .map_err(|_| "PTY manager lock poisoned".to_string())?
            .get(pty_id)
            .cloned()
            .ok_or_else(|| "PTY session not found or exited".to_string())?;
        let mut w = sess
            .writer
            .lock()
            .map_err(|_| "PTY writer lock poisoned".to_string())?;
        w.write_all(&bytes)
            .and_then(|()| w.flush())
            .map_err(|e| format!("PTY write failed: {e}"))
    }

    pub fn resize(&self, pty_id: &str, cols: u16, rows: u16) -> Result<(), String> {
        let cols = cols.clamp(20, 300);
        let rows = rows.clamp(5, 120);
        let sess = self
            .sessions
            .lock()
            .map_err(|_| "PTY manager lock poisoned".to_string())?
            .get(pty_id)
            .cloned()
            .ok_or_else(|| "PTY session not found or exited".to_string())?;
        let m = sess
            .master
            .lock()
            .map_err(|_| "PTY master lock poisoned".to_string())?;
        m.resize(PtySize {
            rows,
            cols,
            pixel_width: 0,
            pixel_height: 0,
        })
        .map_err(|e| format!("PTY resize failed: {e}"))
    }

    pub fn kill(&self, pty_id: &str) -> Result<(), String> {
        // Remove from map first, then kill+wait outside the global lock.
        let sess = self
            .sessions
            .lock()
            .map_err(|_| "PTY manager lock poisoned".to_string())?
            .remove(pty_id);
        if let Some(s) = sess {
            s.kill_and_wait();
        }
        Ok(())
    }

    pub fn kill_all(&self) {
        let all: Vec<Arc<PtySession>> = self
            .sessions
            .lock()
            .map(|mut guard| guard.drain().map(|(_, s)| s).collect())
            .unwrap_or_default();
        for s in all {
            s.kill_and_wait();
        }
    }
}

impl Drop for PtyManager {
    fn drop(&mut self) {
        if Arc::strong_count(&self.sessions) == 1 {
            self.kill_all();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pty_manager_validates_missing_session_and_oversized_b64() {
        let mgr = PtyManager::new();
        assert!(mgr.write("missing", "aGVsbG8=").is_err());
        let huge = "A".repeat(MAX_PTY_WRITE_B64_LEN + 10);
        assert!(mgr.write("missing", &huge).is_err());
        assert!(mgr.resize("missing", 80, 24).is_err());
        assert!(mgr.kill("missing").is_ok());
    }
}
