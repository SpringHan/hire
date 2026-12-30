//! The PTY behind one shell session: the child gets a private terminal, so
//! hire keeps the real one and can detach and attach the shell at will.

use std::{
    fs,
    io::{self, Read, Write},
    os::fd::{AsRawFd, FromRawFd},
    path::Path,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{Sender, SyncSender},
        Arc, Mutex,
    },
};

use anyhow::anyhow;
use portable_pty::{native_pty_system, Child, CommandBuilder, MasterPty, PtySize};

use crate::{error::AppResult, utils::ShellId};

use super::graphics::{GraphicsEvent, GraphicsFilter, GraphicsSupport};

/// The graphics channel of a session's reader thread.
pub struct PtyGraphics {
    pub support: GraphicsSupport,
    pub events: SyncSender<(ShellId, GraphicsEvent)>,
}

pub struct PtyProcess {
    master: Box<dyn MasterPty + Send>,
    writer: Box<dyn Write + Send>,
    child: Box<dyn Child + Send + Sync>,
    size: (u16, u16),
    /// Cell size in pixels; `(0, 0)` when it is unknown.
    cell: (u16, u16),
    /// The reader thread checks this between polls so killing a shell releases
    /// its parsed screen even when a descendant still holds the PTY open.
    reader_stop: Arc<AtomicBool>,
    killed: bool,
}

impl PtyProcess {
    /// Spawn `program` with `args` in a new PTY.
    ///
    /// The reader thread parses the output into `screen`, splits kitty image
    /// sequences off for `graphics`, and sends the shell id through `exited`
    /// when the reader ends (the slave side closed or the shell was killed).
    pub fn spawn(
        program: &str,
        args: &[&str],
        cwd: &Path,
        size: PtySize,
        screen: Arc<Mutex<vt100::Parser>>,
        exited: Sender<ShellId>,
        graphics: PtyGraphics,
        id: ShellId,
    ) -> AppResult<Self>
    {
        let rows = size.rows.max(1);
        let cols = size.cols.max(1);

        let pty_system = native_pty_system();
        let pair = pty_system
            .openpty(PtySize {
                rows,
                cols,
                pixel_width: size.pixel_width,
                pixel_height: size.pixel_height,
            })
            .map_err(|err| anyhow!("Cannot open a pty: {err}"))?;

        let mut command = CommandBuilder::new(program);
        command.args(args);
        command.cwd(cwd);

        let child = pair
            .slave
            .spawn_command(command)
            .map_err(|err| anyhow!("Cannot spawn `{program}`: {err}"))?;

        // The slave end must be closed in the parent, otherwise reads never
        // see EOF when the child exits.
        drop(pair.slave);

        let master_fd = pair
            .master
            .as_raw_fd()
            .ok_or_else(|| anyhow!("The pty has no file descriptor"))?;
        let reader_fd = unsafe { libc::dup(master_fd) };

        if reader_fd < 0 {
            return Err(anyhow!(
                "Cannot duplicate the pty: {}",
                io::Error::last_os_error()
            ).into())
        }

        let _ = unsafe {
            libc::fcntl(reader_fd, libc::F_SETFD, libc::FD_CLOEXEC)
        };
        let mut reader = unsafe { std::fs::File::from_raw_fd(reader_fd) };
        let writer = pair
            .master
            .take_writer()
            .map_err(|err| anyhow!("Cannot write to the pty: {err}"))?;

        let cell = graphics.support.cell;
        let reader_stop = Arc::new(AtomicBool::new(false));
        let stop = reader_stop.clone();

        std::thread::Builder::new()
            .name(format!("hire-shell-{}", id.0))
            .spawn(move || {
                let mut buf = [0u8; 8192];
                let mut filter = GraphicsFilter::new(graphics.support);
                let events = graphics.events;
                let reader_fd = reader.as_raw_fd();

                loop {
                    if stop.load(Ordering::Relaxed) {
                        break
                    }

                    let mut pollfd = libc::pollfd {
                        fd: reader_fd,
                        events: libc::POLLIN,
                        revents: 0,
                    };
                    let ready = unsafe { libc::poll(&mut pollfd, 1, 100) };

                    if ready < 0 {
                        if io::Error::last_os_error().kind() ==
                            io::ErrorKind::Interrupted
                        {
                            continue
                        }

                        break
                    }

                    if ready == 0 || pollfd.revents &
                        (libc::POLLIN | libc::POLLHUP | libc::POLLERR) == 0
                    {
                        continue
                    }

                    match reader.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            let mut parser = screen
                                .lock()
                                .unwrap_or_else(|err| err.into_inner());
                            let (rows, cols) = parser.screen().size();

                            let mut emit = |event: GraphicsEvent| {
                                let _ = events.try_send((id, event));
                            };

                            filter.feed(
                                &buf[..n],
                                rows,
                                cols,
                                &mut *parser,
                                &mut emit,
                            );
                        },
                    }
                }

                let _ = exited.send(id);
            })?;

        Ok(Self {
            master: pair.master,
            writer,
            child,
            size: (rows, cols),
            cell,
            reader_stop,
            killed: false,
        })
    }

    pub fn write(&mut self, bytes: &[u8]) -> AppResult<()> {
        self.writer.write_all(bytes)?;
        self.writer.flush()?;

        Ok(())
    }

    /// Resize the PTY; the kernel sends `SIGWINCH` to the child.
    pub fn resize(&mut self, rows: u16, cols: u16) -> AppResult<()> {
        let rows = rows.max(1);
        let cols = cols.max(1);

        if (rows, cols) == self.size {
            return Ok(())
        }

        self.master
            .resize(PtySize {
                rows,
                cols,
                pixel_width: cols.saturating_mul(self.cell.0),
                pixel_height: rows.saturating_mul(self.cell.1),
            })
            .map_err(|err| anyhow!("Cannot resize the pty: {err}"))?;

        self.size = (rows, cols);
        Ok(())
    }

    /// The pid of the shell's foreground process group (`vim`, `htop`).
    ///
    /// `tcgetpgrp` on the master queries the slave's terminal, not hire's own.
    pub fn foreground_pid(&self) -> Option<u32> {
        let fd = self.master.as_raw_fd()?;

        // SAFETY: `fd` is the open master end of the PTY owned by `self`.
        let pgrp = unsafe { libc::tcgetpgrp(fd) };

        if pgrp <= 0 {
            None
        } else {
            Some(pgrp as u32)
        }
    }

    pub fn kill(&mut self) {
        if self.killed {
            return
        }

        self.killed = true;
        self.reader_stop.store(true, Ordering::Relaxed);
        let _ = self.child.kill();
        if let Some(pid) = self.child.process_id() {
            kill_session(pid);
        }
        // Reap it so a closed session does not leave a zombie behind. SIGKILL
        // makes this immediate.
        let _ = self.child.wait();
    }
}

/// Kill every process in the shell's session, including jobs which outlive the
/// shell itself and would otherwise keep the PTY (and its parser) alive.
fn kill_session(session: u32) {
    let _ = unsafe { libc::kill(-(session as i32), libc::SIGKILL) };

    let Ok(entries) = fs::read_dir("/proc") else {
        return
    };

    for entry in entries.flatten() {
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|name| name.parse::<i32>().ok())
        else {
            continue
        };

        if pid <= 1 {
            continue
        }

        let Ok(stat) = fs::read_to_string(entry.path().join("stat")) else {
            continue
        };
        let Some((_, rest)) = stat.rsplit_once(')') else {
            continue
        };
        let mut fields = rest.split_whitespace();
        let _state = fields.next();
        let _ppid = fields.next();
        let _pgrp = fields.next();

        let Some(owner) = fields.next().and_then(|value| value.parse::<u32>().ok())
        else {
            continue
        };

        if owner == session {
            let _ = unsafe { libc::kill(pid, libc::SIGKILL) };
        }
    }
}

impl Drop for PtyProcess {
    fn drop(&mut self) {
        self.kill();
    }
}
