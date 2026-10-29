//! Private, bounded installation identity. Call only while holding the state lock.
use std::io::Read;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

use ev_protocol::{OwnerDomain, OwnerId};
use serde::{Deserialize, Serialize};

use crate::ServerError;

const MAX: u64 = 4096;

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct AccountBinding {
    uid: u32,
    name: String,
}

impl AccountBinding {
    fn current() -> Result<Self, ServerError> {
        let uid = rustix::process::geteuid();
        if uid != rustix::process::getuid() {
            return Err(ServerError::invalid(
                "server identity requires matching real and effective UIDs",
            ));
        }
        Self::from_lookup(
            uid.as_raw(),
            nix::unistd::User::from_uid(nix::unistd::Uid::from_raw(uid.as_raw())),
        )
    }

    fn from_lookup(
        uid: u32,
        result: nix::Result<Option<nix::unistd::User>>,
    ) -> Result<Self, ServerError> {
        let user = result
            .map_err(|error| {
                ServerError::invalid(format!(
                    "cannot resolve the server OS account; check the OS account database: {error}"
                ))
            })?
            .ok_or_else(|| {
                ServerError::invalid(
                    "cannot resolve the server OS account name; check the OS account database",
                )
            })?;
        // nix decodes names lossily; refuse a replacement character rather than
        // binding two different OS names to an ambiguous stored string.
        if user.uid.as_raw() != uid || user.name.is_empty() || user.name.contains('\u{fffd}') {
            return Err(ServerError::invalid(
                "unsupported server OS account name; an exact nonempty UTF-8 account-database name is required",
            ));
        }
        Ok(Self {
            uid,
            name: user.name,
        })
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    version: u32,
    server_id: OwnerId,
    account_id: OwnerId,
    account_binding: AccountBinding,
}

pub(crate) fn load(state: &Path) -> Result<OwnerDomain, ServerError> {
    load_for(state, AccountBinding::current()?)
}

fn load_for(state: &Path, account: AccountBinding) -> Result<OwnerDomain, ServerError> {
    let path = state.join("server-identity.json");
    let record = match ev_store::fs::open_file(&path, ev_store::fs::OpenMode::ReadOnly) {
        Ok(file) => {
            if file.metadata()?.mode() & 0o077 != 0 {
                return Err(ServerError::invalid(
                    "server-identity.json must be private (mode 0600)",
                ));
            }
            let mut bytes = Vec::new();
            file.take(MAX + 1).read_to_end(&mut bytes)?;
            if bytes.len() as u64 > MAX {
                return Err(ServerError::invalid("server-identity.json exceeds 4 KiB"));
            }
            let value = ev_store::fs::unique_json(&bytes)?;
            let record: Record = serde_json::from_value(value).map_err(|error| {
                ServerError::invalid(format!("invalid server-identity.json: {error}"))
            })?;
            if record.version != 1 {
                return Err(ServerError::invalid(
                    "unsupported server-identity.json version",
                ));
            }
            if record.account_binding != account {
                return Err(ServerError::invalid(
                    "server-identity.json OS account binding changed; restore the original account or explicitly resolve identity migration before starting",
                ));
            }
            record
        }
        Err(ev_store::Error::Io(error)) if error.kind() == std::io::ErrorKind::NotFound => {
            // lstat distinguishes genuine absence from a dangling link.
            match std::fs::symlink_metadata(&path) {
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => (),
                Err(error) => return Err(error.into()),
                Ok(_) => {
                    return Err(ServerError::invalid(
                        "server-identity.json is not an ordinary existing file",
                    ));
                }
            }
            let new_id = || OwnerId::new(ev_store::random_id(16)?).map_err(ServerError::invalid);
            let record = Record {
                version: 1,
                server_id: new_id()?,
                account_id: new_id()?,
                account_binding: account,
            };
            let bytes = serde_json::to_vec(&record)
                .map_err(|error| ServerError::internal(error.to_string()))?;
            if bytes.len() as u64 > MAX {
                return Err(ServerError::invalid(
                    "server OS account name makes server-identity.json exceed 4 KiB",
                ));
            }
            ev_store::fs::replace(&path, &bytes)?;
            record
        }
        Err(error) => return Err(error.into()),
    };
    Ok(OwnerDomain {
        server_id: record.server_id,
        account_id: record.account_id,
    })
}

#[cfg(test)]
pub(crate) fn synthetic() -> OwnerDomain {
    OwnerDomain {
        server_id: OwnerId::new("a".repeat(32)).unwrap(),
        account_id: OwnerId::new("b".repeat(32)).unwrap(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{PermissionsExt, symlink};

    fn account() -> AccountBinding {
        AccountBinding {
            uid: rustix::process::getuid().as_raw(),
            name: "fixture-account".into(),
        }
    }

    #[test]
    fn restart_and_independent_states() {
        let first = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let domain = load_for(first.path(), account()).unwrap();
        assert_eq!(domain, load_for(first.path(), account()).unwrap());
        assert_ne!(domain, load_for(other.path(), account()).unwrap());
        assert_eq!(
            std::fs::metadata(first.path().join("server-identity.json"))
                .unwrap()
                .mode()
                & 0o777,
            0o600
        );
    }

    #[test]
    fn malformed_records_are_never_rewritten() {
        let root = tempfile::tempdir().unwrap();
        load_for(root.path(), account()).unwrap();
        let path = root.path().join("server-identity.json");
        let valid = std::fs::read(&path).unwrap();
        let value: serde_json::Value = serde_json::from_slice(&valid).unwrap();
        let mut cases = vec![
            vec![b' '; 4097],
            b"{}".to_vec(),
            b"null".to_vec(),
            b"{\"version\":1,\"version\":1}".to_vec(),
        ];
        for (field, replacement) in [
            ("version", serde_json::json!(2)),
            ("server_id", serde_json::json!("A".repeat(32))),
            ("account_id", serde_json::json!("x")),
            ("unknown", serde_json::json!(true)),
            (
                "account_binding",
                serde_json::json!({"uid":account().uid,"name":"renamed"}),
            ),
            (
                "account_binding",
                serde_json::json!({"uid":account().uid,"name":"fixture-account","extra":null}),
            ),
            (
                "account_binding",
                serde_json::json!({"uid":account().uid.saturating_add(1),"name":"fixture-account"}),
            ),
            (
                "account_binding",
                serde_json::json!({"uid":1.5,"name":"fixture-account"}),
            ),
        ] {
            let mut changed = value.clone();
            changed[field] = replacement;
            cases.push(serde_json::to_vec(&changed).unwrap());
        }
        for bytes in cases {
            std::fs::write(&path, &bytes).unwrap();
            assert!(load_for(root.path(), account()).is_err());
            assert_eq!(std::fs::read(&path).unwrap(), bytes);
        }
    }

    #[test]
    fn links_and_public_permissions_are_refused() {
        let root = tempfile::tempdir().unwrap();
        load_for(root.path(), account()).unwrap();
        let path = root.path().join("server-identity.json");
        let original = std::fs::read(&path).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o640)).unwrap();
        assert!(load_for(root.path(), account()).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), original);
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        let link = root.path().join("hardlink");
        std::fs::hard_link(&path, &link).unwrap();
        assert!(load_for(root.path(), account()).is_err());
        std::fs::remove_file(&path).unwrap();
        symlink(&link, &path).unwrap();
        assert!(load_for(root.path(), account()).is_err());
        std::fs::remove_file(&path).unwrap();
        symlink(root.path().join("absent"), &path).unwrap();
        assert!(load_for(root.path(), account()).is_err());
        assert_eq!(std::fs::read(&link).unwrap(), original);
    }

    #[test]
    fn persistence_failure_returns_no_domain() {
        let root = tempfile::tempdir().unwrap();
        let absent = root.path().join("missing-parent");
        assert!(load_for(&absent, account()).is_err());
        assert!(!absent.join("server-identity.json").exists());
        let mut oversized_account = account();
        oversized_account.name = "n".repeat(usize::try_from(MAX).unwrap());
        assert!(load_for(root.path(), oversized_account).is_err());
        assert!(!root.path().join("server-identity.json").exists());
    }

    #[test]
    fn account_lookup_refuses_missing_failed_or_ambiguous_names() {
        let uid = nix::unistd::geteuid();
        assert!(AccountBinding::from_lookup(uid.as_raw(), Ok(None)).is_err());
        assert!(AccountBinding::from_lookup(uid.as_raw(), Err(nix::errno::Errno::EIO)).is_err());
        let user = nix::unistd::User::from_uid(uid).unwrap().unwrap();
        let mut wrong_uid = user.clone();
        wrong_uid.uid = nix::unistd::Uid::from_raw(uid.as_raw().saturating_add(1));
        assert!(AccountBinding::from_lookup(uid.as_raw(), Ok(Some(wrong_uid))).is_err());
        for name in ["", "lossy\u{fffd}name"] {
            let mut changed = user.clone();
            changed.name = name.into();
            assert!(AccountBinding::from_lookup(uid.as_raw(), Ok(Some(changed))).is_err());
        }
        assert_eq!(
            AccountBinding::from_lookup(uid.as_raw(), Ok(Some(user.clone())))
                .unwrap()
                .name,
            user.name
        );
    }

    #[test]
    fn current_account_comes_from_os() {
        let account = AccountBinding::current().unwrap();
        assert_eq!(account.uid, rustix::process::geteuid().as_raw());
        assert_ne!(account.name, "");
    }
}
