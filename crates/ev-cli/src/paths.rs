use std::fs::{self, OpenOptions};
use std::io;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

use ev_client::{Client, Endpoint};

use crate::{BUILD, Error, Result};

#[derive(Debug, Clone)]
pub struct Paths {
    pub state: PathBuf,
    pub config: PathBuf,
    pub codex: PathBuf,
}

impl Paths {
    pub fn find() -> Result<Self> {
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .ok_or_else(|| Error::Message("HOME is required to locate ev files".into()))?;
        let cwd = std::env::current_dir()?;
        let path = |key: &str, default: PathBuf| {
            let path = std::env::var_os(key)
                .filter(|value| !value.is_empty())
                .map_or(default, PathBuf::from);
            if path.is_absolute() {
                path
            } else {
                cwd.join(path)
            }
        };
        Ok(Self {
            state: path("EV_STATE", home.join(".local/state/ev")),
            config: path("EV_HOME", home.join(".ev")),
            codex: path("CODEX_HOME", home.join(".codex")),
        })
    }

    pub fn client(&self, id: &str) -> Client {
        Client::new(Endpoint::Socket(self.state.join("ev.sock")), id)
    }

    pub fn local(&self, id: &str, upgrade: bool) -> Result<Client> {
        let client = self.client(id);
        match client.info() {
            Ok(info) => {
                if info.api != 7 {
                    return Err(Error::Message(format!(
                        "local server speaks API {}; stop it with ev stop before starting this build",
                        info.api
                    )));
                }
                if upgrade
                    && !BUILD.contains("-dirty")
                    && info.build != BUILD
                    && Self::replaceable(&client)?
                {
                    self.stop(&client)?;
                    self.start(&client)?;
                }
            }
            Err(ev_client::Error::Io(error))
                if matches!(
                    error.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
                ) =>
            {
                self.start(&client)?;
            }
            Err(error) => return Err(error.into()),
        }
        Ok(client)
    }

    fn replaceable(client: &Client) -> Result<bool> {
        Ok(client.list()?.iter().all(|session| {
            session.turn.is_empty()
                && session.shells == 0
                && !matches!(
                    session.status.as_str(),
                    "running" | "approval" | "question" | "provisioning"
                )
        }))
    }

    pub fn restart(&self, client: &Client) -> Result<()> {
        match client.info() {
            Ok(_) if !Self::replaceable(client)? => {
                return Err(Error::Message(
                    "the local server runs a turn or shells; close them before ev restart".into(),
                ));
            }
            Ok(_) => self.stop(client)?,
            Err(ev_client::Error::Io(error))
                if matches!(
                    error.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
                ) => {}
            Err(error) => return Err(error.into()),
        }
        self.start(client)
    }

    pub fn start(&self, client: &Client) -> Result<()> {
        fs::create_dir_all(&self.state)?;
        fs::set_permissions(&self.state, fs::Permissions::from_mode(0o700))?;
        let log = OpenOptions::new()
            .append(true)
            .create(true)
            .mode(0o600)
            .open(self.state.join("server.log"))?;
        let child = Command::new(std::env::current_exe()?)
            .arg("serve")
            .env("EV_STATE", &self.state)
            .env("EV_HOME", &self.config)
            .env("CODEX_HOME", &self.codex)
            .stdin(Stdio::null())
            .stdout(log.try_clone()?)
            .stderr(log)
            .process_group(0)
            .spawn()?;
        let mut child = DetachedChild(Some(child));
        let until = Instant::now() + Duration::from_secs(15);
        loop {
            if let Ok(info) = client.info() {
                if info.api == 7 {
                    return Ok(());
                }
                return Err(Error::Message(format!(
                    "server started with incompatible API {}",
                    info.api
                )));
            }
            if let Some(status) = child.try_wait()? {
                // a concurrent launcher may have acquired the daemon lock first.
                if client.info().is_ok() {
                    return Ok(());
                }
                return Err(Error::Message(format!(
                    "server exited with {status}; inspect {}",
                    self.state.join("server.log").display()
                )));
            }
            if Instant::now() >= until {
                return Err(Error::Message(format!(
                    "server did not start within 15 seconds; inspect {}",
                    self.state.join("server.log").display()
                )));
            }
            std::thread::sleep(Duration::from_millis(40));
        }
    }

    pub fn stop(&self, client: &Client) -> Result<()> {
        match client.info() {
            Err(ev_client::Error::Io(error))
                if matches!(
                    error.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
                ) =>
            {
                return Ok(());
            }
            result => {
                result?;
            }
        }
        client.shutdown()?;
        let until = Instant::now() + Duration::from_secs(15);
        while Instant::now() < until {
            match client.info() {
                Err(ev_client::Error::Io(error))
                    if matches!(
                        error.kind(),
                        io::ErrorKind::NotFound
                            | io::ErrorKind::ConnectionRefused
                            | io::ErrorKind::ConnectionReset
                            | io::ErrorKind::BrokenPipe
                            | io::ErrorKind::UnexpectedEof
                    ) =>
                {
                    if self.daemon_released()? {
                        return Ok(());
                    }
                    std::thread::sleep(Duration::from_millis(40));
                }
                Err(error) => return Err(error.into()),
                Ok(_) => std::thread::sleep(Duration::from_millis(40)),
            }
        }
        Err(Error::Message(format!(
            "server did not stop within 15 seconds; inspect {}",
            self.state.join("server.log").display()
        )))
    }

    fn daemon_released(&self) -> Result<bool> {
        use rustix::fs::{FlockOperation, Mode, OFlags, flock, open};
        let lock = match open(
            self.state.join("server.lock"),
            OFlags::RDWR | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK,
            Mode::empty(),
        ) {
            Ok(lock) => lock,
            Err(rustix::io::Errno::NOENT) => return Ok(true),
            Err(error) => return Err(std::io::Error::from(error).into()),
        };
        match flock(lock, FlockOperation::NonBlockingLockExclusive) {
            Ok(()) => Ok(true),
            Err(rustix::io::Errno::WOULDBLOCK) => Ok(false),
            Err(error) => Err(std::io::Error::from(error).into()),
        }
    }
}

struct DetachedChild(Option<Child>);

impl DetachedChild {
    fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
        self.0.as_mut().expect("owned detached child").try_wait()
    }
}

impl Drop for DetachedChild {
    fn drop(&mut self) {
        if let Some(mut child) = self.0.take() {
            std::thread::spawn(move || {
                let _ = child.wait();
            });
        }
    }
}
