use crate::Error;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use chrono::{DateTime, Utc};
use fs2::FileExt;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    fmt,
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
#[derive(Clone)]
pub struct Credentials {
    pub token: String,
    pub account: String,
    user: Option<String>,
    access_has_user: bool,
    login: Option<String>,
}
impl fmt::Debug for Credentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Credentials").finish_non_exhaustive()
    }
}
pub(crate) struct Owner {
    account: String,
    user: Option<String>,
    login: Option<String>,
    legacy_token: Option<[u8; 32]>,
}
impl Owner {
    pub(crate) fn accept(&mut self, next: Self) -> bool {
        let users = self.user.as_ref().zip(next.user.as_ref());
        let logins = self.login.as_ref().zip(next.login.as_ref());
        if self.account != next.account
            || users.is_some_and(|(known, incoming)| known != incoming)
            || logins.is_some_and(|(known, incoming)| known != incoming)
        {
            return false;
        }
        let same_bearer = self.legacy_token.is_some() && self.legacy_token == next.legacy_token;
        if users.is_none() && logins.is_none() && !same_bearer {
            return false;
        }
        // a refresh can omit an optional ID. remember earlier evidence so
        // a later conflicting ID still stops the turn.
        self.user = self.user.take().or(next.user);
        self.login = self.login.take().or(next.login);
        self.legacy_token = next.legacy_token;
        true
    }
}
impl Credentials {
    pub(crate) fn owner(&self) -> Owner {
        Owner {
            account: self.account.clone(),
            user: self.user.clone(),
            login: self.login.clone(),
            // if the identity comes from separate login metadata, the
            // same bearer can prove continuity when that metadata changes.
            legacy_token: (!self.access_has_user)
                .then(|| Sha256::digest(self.token.as_bytes()).into()),
        }
    }
}
#[derive(Clone)]
pub struct CodexAuth {
    pub codex_home: PathBuf,
}
impl CodexAuth {
    /// Reads the Codex CLI login. `force` reports that the provider rejected
    /// the current token; ev never refreshes or rewrites the external login.
    pub fn credentials(&self, force: bool, cancel: &AtomicBool) -> Result<Credentials, Error> {
        crate::check_cancel(cancel)?;
        let bytes = private_read(&self.codex_home.join("auth.json"), 64 << 10)
            .map_err(|_| Error::Credentials("read Codex CLI login; run codex login".into()))?;
        let v: Value = serde_json::from_slice(&bytes)
            .map_err(|_| Error::Credentials("invalid Codex CLI login; run codex login".into()))?;
        let tokens = &v["tokens"];
        let token = tokens["access_token"].as_str().unwrap_or_default();
        let claims = claims(token)?;
        if force || !fresh(claims.expires) {
            return Err(Error::Credentials(
                "expired or rejected Codex CLI login; run codex login".into(),
            ));
        }
        let account = nonempty(&tokens["account_id"]).unwrap_or(&claims.account);
        if account.is_empty() {
            return Err(Error::Credentials(
                "missing account ID in Codex CLI login".into(),
            ));
        }
        // older logins can keep the stable user ID only in the ID token.
        let identity = nonempty(&tokens["id_token"]).and_then(|token| jwt_claims(token).ok());
        let id_user = identity
            .as_ref()
            .and_then(|claims| chatgpt_user(&claims[AUTH_NAMESPACE]));
        if claims
            .user
            .as_deref()
            .zip(id_user)
            .is_some_and(|(access, identity)| access != identity)
        {
            return Err(Error::Credentials(
                "conflicting user IDs in Codex CLI login; run codex login".into(),
            ));
        }
        Ok(Credentials {
            token: token.into(),
            account: account.into(),
            access_has_user: claims.user.is_some(),
            user: claims.user.or_else(|| id_user.map(str::to_owned)),
            login: nonempty(&tokens["login_owner_id"]).map(str::to_owned),
        })
    }
}
fn fresh(expires: DateTime<Utc>) -> bool {
    Utc::now() + chrono::Duration::seconds(60) < expires
}
struct Claims {
    expires: DateTime<Utc>,
    account: String,
    user: Option<String>,
}
fn nonempty(value: &Value) -> Option<&str> {
    value.as_str().filter(|s| !s.is_empty())
}
const AUTH_NAMESPACE: &str = "https://api.openai.com/auth";
fn chatgpt_user(auth: &Value) -> Option<&str> {
    // the generic JWT subject is distinct from a ChatGPT user ID.
    nonempty(&auth["chatgpt_user_id"]).or_else(|| nonempty(&auth["user_id"]))
}
fn jwt_claims(token: &str) -> Result<Value, Error> {
    let payload = token
        .split_once('.')
        .and_then(|(_, rest)| rest.split_once('.'))
        .filter(|(_, signature)| !signature.contains('.'))
        .map(|(payload, _)| payload)
        .ok_or_else(|| Error::Credentials("invalid JWT in Codex access token".into()))?;
    let bytes = URL_SAFE_NO_PAD
        .decode(payload)
        .map_err(|_| Error::Credentials("invalid Codex access-token claims".into()))?;
    serde_json::from_slice(&bytes)
        .map_err(|_| Error::Credentials("invalid Codex access-token claims".into()))
}
fn claims(token: &str) -> Result<Claims, Error> {
    let v = jwt_claims(token)?;
    let expires = v["exp"]
        .as_i64()
        .filter(|v| *v > 0)
        .and_then(|n| DateTime::from_timestamp(n, 0))
        .ok_or_else(|| Error::Credentials("missing valid expiry in Codex access token".into()))?;
    let auth = &v[AUTH_NAMESPACE];
    Ok(Claims {
        expires,
        account: nonempty(&auth["chatgpt_account_id"])
            .unwrap_or_default()
            .into(),
        user: chatgpt_user(auth).map(str::to_owned),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn jwt(expires: i64, account: &str) -> String {
        format!("a.{}.c",URL_SAFE_NO_PAD.encode(serde_json::to_vec(&serde_json::json!({"exp":expires,"https://api.openai.com/auth":{"chatgpt_account_id":account}})).unwrap()))
    }
    #[test]
    fn rejected_external_login_is_never_refreshed_or_modified() {
        let scratch = tempfile::tempdir().unwrap();
        let auth = CodexAuth {
            codex_home: scratch.path().to_path_buf(),
        };
        let bytes=serde_json::to_vec(&serde_json::json!({"tokens":{"access_token":jwt(Utc::now().timestamp()+3600,"acct"),"refresh_token":"must-not-send","account_id":"acct"}})).unwrap();
        replace(&scratch.path().join("auth.json"), &bytes).unwrap();
        let cancel = AtomicBool::new(false);
        assert_eq!(auth.credentials(false, &cancel).unwrap().account, "acct");
        assert!(auth.credentials(true, &cancel).is_err());
        assert_eq!(fs::read(scratch.path().join("auth.json")).unwrap(), bytes);
    }
}
