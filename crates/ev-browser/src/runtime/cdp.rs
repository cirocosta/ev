//! The debugger pipe: NUL-framed messages over nonblocking descriptors.
use crate::{Result, check_cancel, err, transport};
use std::{
    fs::File,
    io::{BufRead, BufReader, Write},
    sync::atomic::AtomicBool,
    time::Instant,
};

pub(super) fn channel() -> Result<(File, std::os::fd::OwnedFd)> {
    let (parent, child) = std::os::unix::net::UnixStream::pair()?;
    Ok((
        File::from(std::os::fd::OwnedFd::from(parent)),
        std::os::fd::OwnedFd::from(child),
    ))
}

pub(super) struct Cdp {
    input: BufReader<File>,
    pub(super) output: File,
    frame: Vec<u8>,
    oversized: bool,
}
impl Cdp {
    pub(super) fn new(input: File, output: File) -> Result<Self> {
        use nix::fcntl::{FcntlArg, OFlag, fcntl};
        for file in [&input, &output] {
            fcntl(file, FcntlArg::F_SETFL(OFlag::O_NONBLOCK)).map_err(|e| err(e.to_string()))?;
        }
        Ok(Self {
            input: BufReader::with_capacity(64 << 10, input),
            output,
            frame: Vec::new(),
            oversized: false,
        })
    }
    pub(super) fn send(
        &mut self,
        text: &str,
        deadline: Instant,
        cancel: &AtomicBool,
        closed: &AtomicBool,
    ) -> Result<()> {
        let mut data = text.as_bytes().to_vec();
        data.push(0);
        let mut remaining = data.as_slice();
        while !remaining.is_empty() {
            check_cancel(cancel, closed)?;
            if Instant::now() >= deadline {
                return Err(transport("browser debugger write timed out"));
            }
            match self.output.write(remaining) {
                Ok(0) => return Err(transport("browser debugger short write")),
                Ok(n) => remaining = &remaining[n..],
                Err(e)
                    if matches!(
                        e.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::Interrupted
                    ) =>
                {
                    wait_fd(&self.output, nix::poll::PollFlags::POLLOUT)?;
                }
                Err(_) => return Err(transport("browser debugger write failed")),
            }
        }
        Ok(())
    }
    pub(super) fn read(
        &mut self,
        deadline: Instant,
        cancel: &AtomicBool,
        closed: &AtomicBool,
    ) -> Result<Vec<u8>> {
        loop {
            check_cancel(cancel, closed)?;
            if Instant::now() >= deadline {
                return Err(crate::deadline("browser debugger request timed out"));
            }
            match self.input.fill_buf() {
                Ok([]) => return Err(transport("browser debugger connection closed")),
                Ok(bytes) => {
                    let end = bytes.iter().position(|b| *b == 0);
                    let n = end.map_or(bytes.len(), |n| n + 1);
                    if !self.oversized {
                        let part = if end.is_some() {
                            &bytes[..n - 1]
                        } else {
                            &bytes[..n]
                        };
                        if self.frame.len() + part.len() > 16 << 20 {
                            self.oversized = true;
                            self.frame.clear();
                        } else {
                            self.frame.extend_from_slice(part);
                        }
                    }
                    self.input.consume(n);
                    if end.is_some() {
                        if self.oversized {
                            self.oversized = false;
                            return Err(err(
                                "browser reply exceeds 16 MiB; scope the snapshot or use a smaller viewport",
                            ));
                        }
                        return Ok(std::mem::take(&mut self.frame));
                    }
                }
                Err(e)
                    if matches!(
                        e.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::Interrupted
                    ) =>
                {
                    wait_fd(self.input.get_ref(), nix::poll::PollFlags::POLLIN)?;
                }
                Err(_) => return Err(transport("browser debugger read failed")),
            }
        }
    }
}
fn wait_fd(file: &File, interest: nix::poll::PollFlags) -> Result<()> {
    use std::os::fd::AsFd;
    let mut fds = [nix::poll::PollFd::new(file.as_fd(), interest)];
    match nix::poll::poll(&mut fds, 20u16) {
        Ok(_) | Err(nix::errno::Errno::EINTR) => Ok(()),
        Err(error) => Err(transport(format!("browser pipe readiness: {error}"))),
    }
}
