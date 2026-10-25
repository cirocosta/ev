use crate::{Error, cancelled, client};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use chrono::{DateTime, Utc};
use fs2::FileExt;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    fs::{self, DirBuilder, File, OpenOptions},
    io::{Read, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    sync::atomic::AtomicBool,
    time::{Duration, Instant},
};

pub(crate) fn private_read(path: &Path, limit: u64) -> Result<Vec<u8>, Error> {
    private_read_stamped(path, limit).map(|(bytes, _)| bytes)
}
/// The identity and version of a private file, so a reader can tell when its
/// contents may have changed without reading them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Stamp {
    dev: u64,
    ino: u64,
    len: u64,
    mtime: (i64, i64),
    ctime: (i64, i64),
}
impl Stamp {
    fn of(meta: &fs::Metadata) -> Self {
        Self {
            dev: meta.dev(),
            ino: meta.ino(),
            len: meta.len(),
            mtime: (meta.mtime(), meta.mtime_nsec()),
            ctime: (meta.ctime(), meta.ctime_nsec()),
        }
    }
}
/// Checks a private file without opening it, with the same ownership and mode
/// rules as [`private_read`].
pub(crate) fn private_stamp(path: &Path) -> Result<Stamp, Error> {
    let meta = fs::symlink_metadata(path)?;
    if !meta.is_file()
        || meta.permissions().mode() & 0o077 != 0
        || meta.uid() != nix::unistd::geteuid().as_raw()
    {
        return Err(Error::Credentials(
            "private credential/settings file must be a regular file with mode 0600".into(),
        ));
    }
    Ok(Stamp::of(&meta))
}
/// Reads a private file and returns the stamp of the file it opened.
pub(crate) fn private_read_stamped(path: &Path, limit: u64) -> Result<(Vec<u8>, Stamp), Error> {
    private_stamp(path)?;
    let mut file = OpenOptions::new()
        .read(true)
        .custom_flags(nix::libc::O_NOFOLLOW)
        .open(path)?;
    let opened = file.metadata()?;
    if !opened.is_file()
        || opened.permissions().mode() & 0o077 != 0
        || opened.uid() != nix::unistd::geteuid().as_raw()
    {
        return Err(Error::Credentials(
            "unsafe private credential/settings file".into(),
        ));
    }
    let mut bytes = Vec::new();
    std::io::Read::by_ref(&mut file)
        .take(limit + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err(Error::Credentials(
            "private credential/settings file exceeds size limit".into(),
        ));
    }
    Ok((bytes, Stamp::of(&opened)))
}
pub(crate) fn replace(path: &Path, bytes: &[u8]) -> Result<(), Error> {
    let parent = path
        .parent()
        .ok_or_else(|| Error::Credentials("missing configuration directory".into()))?;
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(parent)?;
    let mut attempt = 0;
    let (temp, mut file) = loop {
        let temp = parent.join(format!(
            ".ev-write-{}-{}-{}",
            std::process::id(),
            Utc::now().timestamp_nanos_opt().unwrap_or_default(),
            attempt
        ));
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&temp)
        {
            Ok(file) => break (temp, file),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                attempt += 1;
            }
            Err(e) => return Err(e.into()),
        }
    };
    let result = (|| {
        file.write_all(bytes)?;
        file.sync_all()?;
        fs::rename(&temp, path)?;
        File::open(parent)?.sync_all()?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(temp);
    }
    result
}
pub(crate) fn lock(path: &Path) -> Result<File, Error> {
    lock_cancellable(path, &AtomicBool::new(false))
}
fn lock_cancellable(path: &Path, cancel: &AtomicBool) -> Result<File, Error> {
    crate::check_cancel(cancel)?;
    if let Some(parent) = path.parent() {
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(parent)?;
    }
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(nix::libc::O_NOFOLLOW)
        .open(path)?;
    let start = Instant::now();
    loop {
        crate::check_cancel(cancel)?;
        match file.try_lock_exclusive() {
            Ok(()) => return Ok(file),
            Err(e)
                if e.kind() == std::io::ErrorKind::WouldBlock
                    && start.elapsed() < Duration::from_secs(5) =>
            {
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(_) => {
                return Err(Error::Credentials(
                    "cannot lock private settings; retry".into(),
                ));
            }
        }
    }
}
#[derive(Debug, Clone)]
pub struct Credentials {
    pub token: String,
    pub account: String,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[allow(clippy::struct_field_names)] // credential file keys match the existing wire format.
struct Token {
    #[serde(default)]
    logged_out: bool,
    access_token: String,
    refresh_token: String,
    account_id: String,
    expires_at: DateTime<Utc>,
}
#[derive(Clone)]
pub struct CodexAuth {
    pub home: PathBuf,
    pub codex_home: PathBuf,
}
impl CodexAuth {
    pub fn credentials(&self, force: bool, cancel: &AtomicBool) -> Result<Credentials, Error> {
        let runtime = crate::runtime()?;
        runtime.block_on(self.credentials_async(force, cancel))
    }
    pub(crate) async fn credentials_async(
        &self,
        force: bool,
        cancel: &AtomicBool,
    ) -> Result<Credentials, Error> {
        self.credentials_async_at(force, cancel, "https://auth.openai.com/oauth/token")
            .await
    }
    async fn credentials_async_at(
        &self,
        force: bool,
        cancel: &AtomicBool,
        endpoint: &str,
    ) -> Result<Credentials, Error> {
        crate::check_cancel(cancel)?;
        let path = self.home.join("codex-auth.json");
        let token = match private_read(&path, 64 << 10) {
            Ok(bytes) => serde_json::from_slice::<Token>(&bytes).map_err(|_| {
                Error::Credentials(
                    "invalid ev Codex credentials; remove codex-auth.json to use codex login"
                        .into(),
                )
            })?,
            Err(Error::Io(e)) if e.kind() == std::io::ErrorKind::NotFound => {
                return self.external(force);
            }
            Err(e) => return Err(e),
        };
        if token.logged_out {
            return Err(Error::Credentials(
                "logged out of Codex in ev; remove codex-auth.json to use codex login".into(),
            ));
        }
        if token.access_token.is_empty()
            || token.refresh_token.is_empty()
            || token.account_id.is_empty()
        {
            return Err(Error::Credentials(
                "incomplete ev Codex credentials; remove codex-auth.json to use codex login".into(),
            ));
        }
        if !force && fresh(token.expires_at) {
            return Ok(token.into());
        }
        let _lock = lock_cancellable(&self.home.join("codex-auth.lock"), cancel)?;
        let mut current: Token = serde_json::from_slice(&private_read(&path, 64 << 10)?)
            .map_err(|_| Error::Credentials("invalid ev Codex credentials".into()))?;
        if current.logged_out {
            return Err(Error::Credentials(
                "logged out of Codex in ev; remove codex-auth.json to use codex login".into(),
            ));
        }
        if current.access_token != token.access_token || (!force && fresh(current.expires_at)) {
            return Ok(current.into());
        }
        let http = client()?;
        let request = http
            .post(endpoint)
            .form(&[
                ("client_id", "app_EMoamEEZ73f0CkXaXp7hrann"),
                ("grant_type", "refresh_token"),
                ("refresh_token", current.refresh_token.as_str()),
            ])
            .timeout(Duration::from_secs(30))
            .send();
        let response =
            tokio::select! {()=cancelled(cancel)=>return Err(Error::Cancelled),r=request=>r?};
        if !response.status().is_success() {
            return Err(Error::Credentials(format!(
                "rejected Codex token refresh (HTTP {}); remove codex-auth.json to use codex login",
                response.status().as_u16()
            )));
        }
        let bytes = crate::read_response(response, 64 << 10, cancel).await?;
        let value: Value = serde_json::from_slice(&bytes)
            .map_err(|_| Error::Credentials("invalid Codex token response".into()))?;
        let access = value["access_token"]
            .as_str()
            .ok_or_else(|| Error::Credentials("missing Codex access token".into()))?;
        let (expires, account) = claims(access)?;
        let lifetime = value["expires_in"].as_i64().unwrap_or_default();
        if !(0..=366 * 24 * 3600).contains(&lifetime) {
            return Err(Error::Credentials("invalid Codex token lifetime".into()));
        }
        current.access_token = access.into();
        if let Some(refresh) = value["refresh_token"].as_str().filter(|v| !v.is_empty()) {
            current.refresh_token = refresh.into();
        }
        if !account.is_empty() {
            current.account_id = account;
        }
        current.expires_at = if lifetime > 0 {
            Utc::now() + chrono::Duration::seconds(lifetime)
        } else {
            expires
        };
        replace(&path, &serde_json::to_vec(&current)?)?;
        Ok(current.into())
    }
    fn external(&self, force: bool) -> Result<Credentials, Error> {
        let bytes = private_read(&self.codex_home.join("auth.json"), 64 << 10)
            .map_err(|_| Error::Credentials("read Codex CLI login; run codex login".into()))?;
        let v: Value = serde_json::from_slice(&bytes)
            .map_err(|_| Error::Credentials("invalid Codex CLI login; run codex login".into()))?;
        let token = v["tokens"]["access_token"].as_str().unwrap_or_default();
        let (expires, mut account) = claims(token)?;
        if force || !fresh(expires) {
            return Err(Error::Credentials(
                "expired or rejected Codex CLI login; run codex login".into(),
            ));
        }
        if let Some(id) = v["tokens"]["account_id"].as_str().filter(|v| !v.is_empty()) {
            account = id.into();
        }
        if account.is_empty() {
            return Err(Error::Credentials(
                "missing account ID in Codex CLI login".into(),
            ));
        }
        Ok(Credentials {
            token: token.into(),
            account,
        })
    }
}
impl From<Token> for Credentials {
    fn from(t: Token) -> Self {
        Self {
            token: t.access_token,
            account: t.account_id,
        }
    }
}
fn fresh(expires: DateTime<Utc>) -> bool {
    Utc::now() + chrono::Duration::seconds(60) < expires
}
fn claims(token: &str) -> Result<(DateTime<Utc>, String), Error> {
    let pieces: Vec<_> = token.split('.').collect();
    if pieces.len() != 3 {
        return Err(Error::Credentials(
            "invalid JWT in Codex access token".into(),
        ));
    }
    let bytes = URL_SAFE_NO_PAD
        .decode(pieces[1])
        .map_err(|_| Error::Credentials("invalid Codex access-token claims".into()))?;
    let v: Value = serde_json::from_slice(&bytes)
        .map_err(|_| Error::Credentials("invalid Codex access-token claims".into()))?;
    let expires = v["exp"]
        .as_i64()
        .filter(|v| *v > 0)
        .and_then(|n| DateTime::from_timestamp(n, 0))
        .ok_or_else(|| Error::Credentials("missing valid expiry in Codex access token".into()))?;
    Ok((
        expires,
        v["https://api.openai.com/auth"]["chatgpt_account_id"]
            .as_str()
            .unwrap_or_default()
            .into(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{BufRead, BufReader},
        net::TcpListener,
    };
    struct Scratch(PathBuf);
    impl Scratch {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!(
                "ev-auth-{}-{}",
                std::process::id(),
                Utc::now().timestamp_nanos_opt().unwrap()
            ));
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    fn jwt(expires: i64, account: &str) -> String {
        format!("a.{}.c",URL_SAFE_NO_PAD.encode(serde_json::to_vec(&serde_json::json!({"exp":expires,"https://api.openai.com/auth":{"chatgpt_account_id":account}})).unwrap()))
    }
    #[test]
    fn owned_expired_credentials_rotate_once_and_preserve_external_file() {
        let scratch = Scratch::new();
        let auth = CodexAuth {
            home: scratch.0.join("ev"),
            codex_home: scratch.0.join("codex"),
        };
        let old = Token {
            logged_out: false,
            access_token: jwt(1, "acct"),
            refresh_token: "owned-refresh".into(),
            account_id: "acct".into(),
            expires_at: DateTime::from_timestamp(1, 0).unwrap(),
        };
        replace(
            &auth.home.join("codex-auth.json"),
            &serde_json::to_vec(&old).unwrap(),
        )
        .unwrap();
        replace(&auth.codex_home.join("auth.json"), b"external sentinel").unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = format!("http://{}/token", listener.local_addr().unwrap());
        let access = jwt(Utc::now().timestamp() + 3600, "acct");
        let expected = access.clone();
        let server = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream);
            let mut length = 0;
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if line == "\r\n" {
                    break;
                }
                if let Some((name, value)) = line.split_once(':')
                    && name.eq_ignore_ascii_case("content-length")
                {
                    length = value.trim().parse().unwrap();
                }
            }
            let mut request = vec![0; length];
            reader.read_exact(&mut request).unwrap();
            assert!(String::from_utf8_lossy(&request).contains("owned-refresh"));
            let body=serde_json::json!({"access_token":access,"refresh_token":"rotated","expires_in":3600}).to_string();
            write!(
                reader.get_mut(),
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            )
            .unwrap();
        });
        let cancel = AtomicBool::new(false);
        let credentials = crate::runtime()
            .unwrap()
            .block_on(auth.credentials_async_at(false, &cancel, &endpoint))
            .unwrap();
        assert_eq!(credentials.token, expected);
        let stored: Token = serde_json::from_slice(
            &private_read(&auth.home.join("codex-auth.json"), 64 << 10).unwrap(),
        )
        .unwrap();
        assert_eq!(stored.refresh_token, "rotated");
        assert_eq!(
            fs::read(auth.codex_home.join("auth.json")).unwrap(),
            b"external sentinel"
        );
        server.join().unwrap();
        assert_eq!(auth.credentials(false, &cancel).unwrap().token, expected);
    }
    #[test]
    fn rejected_external_login_is_never_refreshed_or_modified() {
        let scratch = Scratch::new();
        let auth = CodexAuth {
            home: scratch.0.join("ev"),
            codex_home: scratch.0.clone(),
        };
        let bytes=serde_json::to_vec(&serde_json::json!({"tokens":{"access_token":jwt(Utc::now().timestamp()+3600,"acct"),"refresh_token":"must-not-send","account_id":"acct"}})).unwrap();
        replace(&scratch.0.join("auth.json"), &bytes).unwrap();
        assert!(auth.credentials(true, &AtomicBool::new(false)).is_err());
        assert_eq!(fs::read(scratch.0.join("auth.json")).unwrap(), bytes);
    }
    #[test]
    fn corrupt_owned_auth_does_not_fall_back_to_valid_external_login() {
        let scratch = Scratch::new();
        let auth = CodexAuth {
            home: scratch.0.join("ev"),
            codex_home: scratch.0.clone(),
        };
        replace(&auth.home.join("codex-auth.json"), b"{}").unwrap();
        replace(&scratch.0.join("auth.json"),&serde_json::to_vec(&serde_json::json!({"tokens":{"access_token":jwt(Utc::now().timestamp()+3600,"acct"),"account_id":"acct"}})).unwrap()).unwrap();
        assert!(auth.credentials(false, &AtomicBool::new(false)).is_err());
    }
    #[test]
    fn cancelling_refresh_interrupts_an_owned_lock_wait_without_network() {
        let scratch = Scratch::new();
        let auth = CodexAuth {
            home: scratch.0.join("ev"),
            codex_home: scratch.0.clone(),
        };
        replace(
            &auth.home.join("codex-auth.json"),
            &serde_json::to_vec(&Token {
                logged_out: false,
                access_token: "expired".into(),
                refresh_token: "do-not-send".into(),
                account_id: "account".into(),
                expires_at: Utc::now() - chrono::Duration::hours(1),
            })
            .unwrap(),
        )
        .unwrap();
        let held = lock(&auth.home.join("codex-auth.lock")).unwrap();
        let cancel = AtomicBool::new(false);
        std::thread::scope(|scope| {
            let started = Instant::now();
            let worker = scope.spawn(|| auth.credentials(false, &cancel));
            std::thread::sleep(Duration::from_millis(30));
            cancel.store(true, std::sync::atomic::Ordering::Release);
            assert!(matches!(worker.join().unwrap(), Err(Error::Cancelled)));
            assert!(started.elapsed() < Duration::from_secs(2));
        });
        drop(held);
    }
}
