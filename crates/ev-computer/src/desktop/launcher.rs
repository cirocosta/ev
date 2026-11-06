//! The parent owns transient launchers independently of helpers and launched apps.
use super::{Context, Failure, Result};
use serde_json::{Value, json};
use std::{
    process::{Command, Stdio},
    time::{Duration, Instant},
};
pub(super) fn run(mut command: Command, cx: &Context<'_>) -> Result<Value> {
    cx.check()?;
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| Failure::new("UNSUPPORTED", "native application launcher unavailable"))?;
    let pid = child.id();
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => {
                return Ok(
                    json!({"launcher_pid":pid,"launcher_reaped":true,"delivery":"delivered_unverified","retry_safe":false}),
                );
            }
            Ok(Some(status)) => {
                return Err(Failure {
                    code: "ACTION_FAILED",
                    message: format!("application launcher failed after dispatch ({status})"),
                    delivery: "uncertain",
                    reset: false,
                    details: None,
                    posts: None,
                });
            }
            Ok(None) => {}
            Err(_) => break,
        }
        if let Err(mut error) = cx.check() {
            // kill only the owned transient launcher, never the application it may have started.
            let _ = child.kill();
            let end = Instant::now() + Duration::from_millis(250);
            while Instant::now() < end {
                if matches!(child.try_wait(), Ok(Some(_))) {
                    error.delivery = "uncertain";
                    return Err(error);
                }
                std::thread::sleep(Duration::from_millis(2));
            }
            error
                .message
                .push_str("; launcher termination/reaping unconfirmed");
            error.delivery = "uncertain";
            return Err(error);
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    let _ = child.kill();
    let end = Instant::now() + Duration::from_millis(250);
    while Instant::now() < end {
        if matches!(child.try_wait(), Ok(Some(_))) {
            return Err(Failure {
                code: "INTERNAL",
                message: "launcher status failed; owned launcher reaped".into(),
                delivery: "uncertain",
                reset: false,
                details: None,
                posts: None,
            });
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    Err(Failure {
        code: "INTERNAL",
        message: "launcher termination/reaping unconfirmed".into(),
        delivery: "uncertain",
        reset: false,
        details: None,
        posts: None,
    })
}
