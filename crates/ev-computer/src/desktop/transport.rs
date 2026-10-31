//! Bounded request transport; a stalled native worker is terminated before returning.
use super::{Context, Failure, Result};
use serde_json::{Value, json};
use std::{
    io::{Read, Write},
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
    time::{Duration, Instant},
};
#[derive(Default)]
pub(super) struct Pipe {
    child: Option<Child>,
    input: Option<ChildStdin>,
    output: Option<ChildStdout>,
}
impl Pipe {
    fn start(&mut self, path: &std::path::Path, args: &[&str], cx: &Context<'_>) -> Result<()> {
        if self.child.is_some() {
            return Ok(());
        }
        cx.check()?;
        let child = Command::new(path)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| Failure::new("INTERNAL", "start AX helper"))?;
        self.child = Some(child);
        let child = self
            .child
            .as_mut()
            .ok_or_else(|| Failure::new("INTERNAL", "native helper unavailable"))?;
        let input = child
            .stdin
            .take()
            .ok_or_else(|| Failure::new("INTERNAL", "AX helper input unavailable"))?;
        let output = child
            .stdout
            .take()
            .ok_or_else(|| Failure::new("INTERNAL", "AX helper output unavailable"))?;
        for fd in [
            &input as &dyn std::os::fd::AsFd,
            &output as &dyn std::os::fd::AsFd,
        ] {
            use nix::fcntl::{FcntlArg, OFlag, fcntl};
            let flags = fcntl(fd, FcntlArg::F_GETFL)
                .map_err(|_| Failure::new("INTERNAL", "AX pipe flags"))?;
            fcntl(
                fd,
                FcntlArg::F_SETFL(OFlag::from_bits_truncate(flags) | OFlag::O_NONBLOCK),
            )
            .map_err(|_| Failure::new("INTERNAL", "AX nonblocking pipe"))?;
        }
        self.input = Some(input);
        self.output = Some(output);
        Ok(())
    }
    pub(super) fn call(
        &mut self,
        path: &std::path::Path,
        args: &[&str],
        op: &str,
        data: &Value,
        cx: &Context<'_>,
        mutation: bool,
    ) -> Result<Value> {
        if let Err(mut error) = self.start(path, args, cx) {
            if !self.stop() {
                error.message.push_str("; helper cleanup unconfirmed");
            }
            error.reset = true;
            return Err(error);
        }
        cx.check()?;
        let bytes = serde_json::to_vec(&json!({"op":op,"data":data}))
            .map_err(|_| Failure::new("INTERNAL", "encode AX request"))?;
        if bytes.len() > 256 * 1024 {
            return Err(Failure::new(
                "LIMIT_EXCEEDED",
                "private native request exceeds 256 KiB",
            ));
        }
        let mut bytes = bytes;
        bytes.push(b'\n');
        let mut sent = false;
        let result = (|| {
            let mut offset = 0;
            while offset < bytes.len() {
                cx.check()?;
                match self
                    .input
                    .as_mut()
                    .ok_or_else(|| Failure::new("INTERNAL", "AX helper closed"))?
                    .write(&bytes[offset..])
                {
                    Ok(0) => return Err(Failure::new("INTERNAL", "AX pipe closed")),
                    Ok(n) => {
                        offset += n;
                        sent = true;
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        cx.check()?;
                        std::thread::sleep(Duration::from_millis(2));
                    }
                    Err(_) => return Err(Failure::new("INTERNAL", "write AX request")),
                }
            }
            let mut output = Vec::new();
            let mut chunk = [0; 8192];
            loop {
                cx.check()?;
                match self
                    .output
                    .as_mut()
                    .ok_or_else(|| Failure::new("INTERNAL", "AX helper closed"))?
                    .read(&mut chunk)
                {
                    Ok(0) => return Err(Failure::new("INTERNAL", "AX helper exited")),
                    Ok(n) => {
                        if output.len() + n
                            > if op == "windows" {
                                2 * 1024 * 1024
                            } else if op == "prepare_input" {
                                256 * 1024
                            } else {
                                64 * 1024
                            }
                        {
                            return Err(Failure::new("LIMIT_EXCEEDED", "AX reply exceeds 64 KiB"));
                        }
                        output.extend_from_slice(&chunk[..n]);
                        if output.last() == Some(&b'\n') {
                            break;
                        }
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        cx.check()?;
                        std::thread::sleep(Duration::from_millis(2));
                    }
                    Err(_) => return Err(Failure::new("INTERNAL", "read AX response")),
                }
            }
            let response: Value = serde_json::from_slice(&output)
                .map_err(|_| Failure::new("INTERNAL", "invalid AX response"))?;
            Ok(response)
        })();
        let response = match result {
            Ok(v) => v,
            Err(mut e) => {
                if !self.stop() {
                    e.message
                        .push_str("; native helper termination/reaping unconfirmed");
                }
                e.reset = true;
                if mutation && sent {
                    e.delivery = "uncertain";
                }
                return Err(e);
            }
        };
        native_error(&response, mutation)?;
        Ok(response["data"].clone())
    }
    fn stop(&mut self) -> bool {
        self.input = None;
        self.output = None;
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let end = Instant::now() + Duration::from_millis(250);
            while Instant::now() < end {
                if matches!(child.try_wait(), Ok(Some(_))) {
                    return true;
                }
                std::thread::sleep(Duration::from_millis(2));
            }
            return false;
        }
        true
    }
}
impl Drop for Pipe {
    fn drop(&mut self) {
        self.stop();
    }
}

fn native_error(response: &Value, mutation: bool) -> Result<()> {
    if let Some(error) = response.get("error") {
        let code = match error["code"].as_str().unwrap_or("INTERNAL") {
            "UNSUPPORTED" => "UNSUPPORTED",
            "STALE_REF" => "STALE_REF",
            "PERMISSION_DENIED" => "PERMISSION_DENIED",
            "LIMIT_EXCEEDED" => "LIMIT_EXCEEDED",
            "AMBIGUOUS" => "AMBIGUOUS",
            "APP_NOT_FOUND" => "APP_NOT_FOUND",
            "WINDOW_NOT_FOUND" => "WINDOW_NOT_FOUND",
            "ELEMENT_NOT_FOUND" => "ELEMENT_NOT_FOUND",
            "TIMEOUT" => "TIMEOUT",
            "CANCELLED" => "CANCELLED",
            "NO_DESKTOP" => "NO_DESKTOP",
            "INVALID_ARGS" => "INVALID_ARGS",
            _ => "ACTION_FAILED",
        };
        let mut failure = Failure::new(
            code,
            error["message"].as_str().unwrap_or("AX operation failed"),
        );
        failure.reset = error["reset"] == true;
        if mutation && error["dispatched"] == true {
            failure.delivery = "uncertain";
        }
        return Err(failure);
    }
    Ok(())
}
