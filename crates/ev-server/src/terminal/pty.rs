//! An owned nonblocking Unix PTY. Cleanup never waits in an unbounded child drop.
use ev_protocol::terminal::Size;
use nix::{
    fcntl::{FcntlArg, FdFlag, OFlag, fcntl},
    pty::openpty,
    sys::signal::{Signal, killpg},
    unistd::{Pid, setsid, tcgetpgrp},
};
use std::{
    fs::File,
    io::{self, Read, Write},
    os::{
        fd::{AsFd, AsRawFd},
        unix::process::CommandExt,
    },
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

pub(super) struct Pty {
    pub master: File,
    child: Child,
    pid: Pid,
    cleaned: bool,
}
impl Pty {
    pub fn spawn(
        cwd: &str,
        session: &str,
        size: Size,
        shell: Option<(&str, &[&str])>,
    ) -> io::Result<Self> {
        let window = window(size);
        let pair = openpty(Some(&window), None).map_err(io::Error::other)?;
        for fd in [&pair.master, &pair.slave] {
            fcntl(fd, FcntlArg::F_SETFD(FdFlag::FD_CLOEXEC)).map_err(io::Error::other)?;
        }
        let slave = File::from(pair.slave);
        let program = std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".into());
        let (program, args) = shell.unwrap_or((&program, &["-l"]));
        let mut command = Command::new(program);
        command
            .args(args)
            .current_dir(cwd)
            .env("TERM", "xterm-256color")
            .env("COLORTERM", "truecolor")
            .env("TERM_PROGRAM", "ev")
            .env("TERM_PROGRAM_VERSION", env!("CARGO_PKG_VERSION"))
            .env("EV_TERM", "1")
            .env("EV_SESSION", session)
            .stdin(Stdio::from(slave.try_clone()?))
            .stdout(Stdio::from(slave.try_clone()?))
            .stderr(Stdio::from(slave));
        // only async-signal-safe syscalls run after fork; stdio is already duplicated.
        #[allow(unsafe_code)]
        unsafe {
            command.pre_exec(|| {
                setsid().map_err(|error| io::Error::from_raw_os_error(error as i32))?;
                // the request is narrower than `ioctl` takes on macOS only.
                #[allow(clippy::useless_conversion)]
                let request = nix::libc::TIOCSCTTY.into();
                if nix::libc::ioctl(0, request, 0) < 0 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let master = File::from(pair.master);
        fcntl(&master, FcntlArg::F_SETFL(OFlag::O_NONBLOCK)).map_err(io::Error::other)?;
        let child = command.spawn()?;
        let pid = Pid::from_raw(i32::try_from(child.id()).map_err(io::Error::other)?);
        Ok(Self {
            master,
            child,
            pid,
            cleaned: false,
        })
    }
    pub fn resize(&self, size: Size) -> io::Result<()> {
        // TIOCSWINSZ reads a valid stack winsize for this owned file descriptor.
        #[allow(unsafe_code)]
        let result = unsafe {
            nix::libc::ioctl(
                self.master.as_raw_fd(),
                nix::libc::TIOCSWINSZ,
                &window(size),
            )
        };
        if result < 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        }
    }
    pub fn exited(&mut self) -> io::Result<Option<std::process::ExitStatus>> {
        self.child.try_wait()
    }
    pub fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.master.read(buffer)
    }
    pub fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.master.write(bytes)
    }
    pub fn cleanup(&mut self) {
        if self.cleaned {
            return;
        }
        self.cleaned = true;
        let foreground = tcgetpgrp(self.master.as_fd())
            .ok()
            .filter(|pid| pid.as_raw() > 0);
        for signal in [Signal::SIGHUP, Signal::SIGTERM, Signal::SIGKILL] {
            let _ = killpg(self.pid, signal);
            if let Some(group) = foreground.filter(|p| *p != self.pid) {
                let _ = killpg(group, signal);
            }
            let deadline = Instant::now() + Duration::from_millis(100);
            loop {
                if !matches!(self.child.try_wait(), Ok(None)) {
                    break;
                }
                if Instant::now() >= deadline {
                    break;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        // try_wait reaps without an unbounded wait, even on an uninterruptible child.
        let _ = self.child.try_wait();
    }
}
impl Drop for Pty {
    fn drop(&mut self) {
        self.cleanup();
    }
}
fn window(size: Size) -> nix::pty::Winsize {
    nix::pty::Winsize {
        ws_row: size.rows,
        ws_col: size.cols,
        ws_xpixel: size.cols.saturating_mul(size.cell_width),
        ws_ypixel: size.rows.saturating_mul(size.cell_height),
    }
}
