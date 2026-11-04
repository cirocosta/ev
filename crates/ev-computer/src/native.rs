//! Bounded helper process runs for the macOS adapter.
use crate::Error;
use std::{
    io::Read,
    process::{Command, Stdio},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};
fn check(cancel: &AtomicBool, deadline: Instant) -> Result<(), Error> {
    if cancel.load(Ordering::Acquire) {
        return Err("computer action cancelled".into());
    }
    if Instant::now() >= deadline {
        return Err("computer action timed out; inspect the window before repeating input".into());
    }
    Ok(())
}
pub fn run_post(
    mut command: Command,
    cancel: &AtomicBool,
    deadline: Instant,
) -> Result<Vec<u8>, Error> {
    use std::os::unix::process::CommandExt;
    check(cancel, deadline)?;
    command
        .process_group(0)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command.spawn()?;
    let result = (|| {
        let mut stdout = child
            .stdout
            .take()
            .ok_or("native helper stdout is unavailable")?;
        let mut stderr = child
            .stderr
            .take()
            .ok_or("native helper stderr is unavailable")?;
        nonblocking(&stdout)?;
        nonblocking(&stderr)?;
        let mut output = Vec::new();
        let mut diagnostic = Vec::new();
        let mut output_done = false;
        let mut diagnostic_done = false;
        let mut status = None;
        loop {
            check(cancel, deadline)?;
            if !output_done {
                output_done = drain(&mut stdout, &mut output, 64 << 10)?;
            }
            if !diagnostic_done {
                diagnostic_done = drain(&mut stderr, &mut diagnostic, 2048)?;
            }
            if status.is_none() {
                status = child.try_wait()?;
            }
            if let Some(status) = status
                && output_done
                && diagnostic_done
            {
                if !status.success() {
                    // no request payload or typed text is included in transport diagnostics.
                    return Err("computer native post helper exited unsuccessfully; dispatch may have occurred".into());
                }
                return Ok(output);
            }
            thread_sleep(deadline);
        }
    })();
    if let Err(error) = result {
        // kill only this owned helper group; a kill never proves that no event was posted.
        if let Ok(pid) = i32::try_from(child.id()) {
            let _ = nix::sys::signal::killpg(
                nix::unistd::Pid::from_raw(pid),
                nix::sys::signal::Signal::SIGKILL,
            );
        }
        let _ = child.kill();
        let reap_deadline = Instant::now() + Duration::from_millis(250);
        loop {
            match child.try_wait() {
                Ok(Some(_)) => break,
                Ok(None) if Instant::now() < reap_deadline => thread_sleep(reap_deadline),
                _ => {
                    return Err(format!(
                        "{error}; native helper reaping unconfirmed; cleanup remains uncertain"
                    )
                    .into());
                }
            }
        }
        return Err(error);
    }
    result
}
fn thread_sleep(deadline: Instant) {
    std::thread::sleep(
        Duration::from_millis(2).min(deadline.saturating_duration_since(Instant::now())),
    );
}
fn nonblocking(pipe: &impl std::os::fd::AsFd) -> Result<(), Error> {
    use nix::fcntl::{FcntlArg, OFlag, fcntl};
    let flags = OFlag::from_bits_truncate(fcntl(pipe, FcntlArg::F_GETFL)?);
    fcntl(pipe, FcntlArg::F_SETFL(flags | OFlag::O_NONBLOCK))?;
    Ok(())
}
fn drain(stream: &mut impl Read, retained: &mut Vec<u8>, bound: usize) -> Result<bool, Error> {
    let mut chunk = [0; 8192];
    // bound work per poll even if a broken helper continuously writes.
    for _ in 0..8 {
        match stream.read(&mut chunk) {
            Ok(0) => return Ok(true),
            Ok(count) => {
                if count > bound.saturating_sub(retained.len()) {
                    return Err(
                        "native post output exceeds limit; dispatch may have occurred".into(),
                    );
                }
                retained.extend_from_slice(&chunk[..count]);
            }
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => return Ok(false),
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error.into()),
        }
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::run_post;
    use std::{
        process::Command,
        sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        },
        time::{Duration, Instant},
    };

    #[test]
    fn checked_post_wait_observes_inflight_cancellation() {
        let _processes = crate::PROCESS_TESTS.lock().unwrap();
        let cancel = Arc::new(AtomicBool::new(false));
        let signal = cancel.clone();
        let setter = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(30));
            signal.store(true, Ordering::Release);
        });
        let mut command = Command::new("/bin/sh");
        command.args(["-c", "sleep 1"]);
        let began = Instant::now();
        let result = run_post(command, &cancel, began + Duration::from_secs(3));
        setter.join().unwrap();
        eprintln!(
            "in-flight cancellation plus owned-helper reaping: {:?}",
            began.elapsed()
        );
        let error = result.unwrap_err().to_string();
        assert!(error.contains("cancelled"), "{error}");
        assert!(began.elapsed() < Duration::from_millis(750));
    }

    #[test]
    fn post_wait_bounds_inherited_pipe_and_terminates_owned_group() {
        let _processes = crate::PROCESS_TESTS.lock().unwrap();
        let mut command = Command::new("/bin/sh");
        command.args(["-c", "sleep 1 & exit 0"]);
        let began = Instant::now();
        let result = run_post(
            command,
            &AtomicBool::new(false),
            began + Duration::from_millis(40),
        );
        eprintln!(
            "inherited pipe timeout plus owned-helper reaping: {:?}",
            began.elapsed()
        );
        let error = result.unwrap_err().to_string();
        assert!(error.contains("timed out"), "{error}");
        assert!(began.elapsed() < Duration::from_millis(750));
    }

    #[test]
    fn post_wait_returns_helper_output() {
        let _processes = crate::PROCESS_TESTS.lock().unwrap();
        let mut command = Command::new("/bin/sh");
        command.args(["-c", "printf true"]);
        let output = run_post(
            command,
            &AtomicBool::new(false),
            Instant::now() + Duration::from_secs(1),
        )
        .unwrap();
        assert_eq!(output, b"true");
    }
}
