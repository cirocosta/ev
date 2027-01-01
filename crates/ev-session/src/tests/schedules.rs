//! What the tests of interval schedules run in.
use super::{Script, fixture};
use crate::{Arc, Manager, Session, lock, new_id};
use ev_store::interval::{Binding, Creation, Grant, Store};
use std::path::PathBuf;
use std::sync::atomic::Ordering;

/// The first revision of a schedule for `session`.
pub(crate) fn creation(
    session: &str,
    incarnation: &str,
    first_due: i64,
    interval: i64,
    instruction: &str,
    expires: i64,
) -> Creation {
    Creation {
        first_due,
        interval,
        grant: Grant {
            revision: 1,
            instruction: instruction.into(),
            session: session.into(),
            incarnation: incarnation.into(),
            expires,
        },
    }
}

/// A session in a directory private enough to hold schedules.
pub(crate) struct Scheduled {
    pub(crate) root: PathBuf,
    pub(crate) manager: Manager,
    pub(crate) session: Arc<Session>,
    pub(crate) incarnation: String,
    pub(crate) script: Script,
}

impl Scheduled {
    pub(crate) fn new() -> Self {
        let script = Script::default();
        let (root, manager, session) = fixture(&script);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        let incarnation = lock(&session.inner).state.view.session.incarnation.clone();
        Self {
            root,
            manager,
            session,
            incarnation: incarnation.unwrap(),
            script,
        }
    }

    /// Its model's calls wait until [`Self::release`], so a turn keeps the
    /// session busy.
    pub(crate) fn held() -> Self {
        let scheduled = Self::new();
        scheduled.script.release.store(false, Ordering::Release);
        scheduled
    }

    pub(crate) fn release(&self) {
        self.script.release.store(true, Ordering::Release);
    }

    /// A schedule granted to the session, due at `first` and every 60
    /// seconds until `expires`.
    pub(crate) fn schedule(&self, name: &str, first: i64, expires: i64) -> Store {
        let store = Store::open(self.root.join(name));
        store.create(first, 60, 1).unwrap();
        store
            .grant(
                &store.read().unwrap().unwrap(),
                "scheduled".into(),
                self.session.id(),
                self.incarnation.clone(),
                expires,
                0,
            )
            .unwrap();
        store
    }

    /// Binds the occurrence due at `now` and leaves it, as a crash between
    /// binding and admission does.
    pub(crate) fn bind(&self, store: &Store, now: i64) -> Binding {
        let record = store.read().unwrap().unwrap();
        store
            .bind_granted(
                &record,
                now,
                new_id(),
                self.session.id(),
                self.incarnation.clone(),
            )
            .unwrap()
            .0
    }
}

impl Drop for Scheduled {
    fn drop(&mut self) {
        self.release();
        let _ = self.manager.shutdown();
        let _ = std::fs::remove_dir_all(&self.root);
    }
}
