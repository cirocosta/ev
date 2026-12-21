//! Pages: tabs the window owns rather than a session. Home's new-session
//! draft and Settings each open as a tab of their own, one of each per
//! window, placed in the panes like a session or a view
//! ([`Resource::Page`](crate::panes::Resource::Page)).
//!
//! The registry holds only which serial names which page. Home's draft
//! stays in [`crate::start::Start`] and the settings in
//! [`crate::settings`], both window-wide, so a page can leave and come
//! back without losing either. Serials are never reused, so a page that
//! closes and opens again gets fresh node ids.

/// Which page a serial names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page {
    /// Home: "What would you like to do?" and the composer.
    Home,
    Pending,
    /// The viewer's settings.
    Settings,
}

impl Page {
    /// The words of the page's tab.
    pub fn label(self) -> &'static str {
        match self {
            Page::Home | Page::Pending => "New session",
            Page::Settings => "Settings",
        }
    }
}

/// The open pages.
#[derive(Debug, Default)]
pub struct Pages {
    serial: u64,
    home: Option<u64>,
    settings: Option<u64>,
    /// The words of each, which are those of the message it was sent.
    pending: std::collections::BTreeMap<u64, Option<String>>,
}

impl Pages {
    /// The page `serial` names, if it is open.
    pub fn kind(&self, serial: u64) -> Option<Page> {
        if self.home == Some(serial) {
            Some(Page::Home)
        } else if self.pending.contains_key(&serial) {
            Some(Page::Pending)
        } else if self.settings == Some(serial) {
            Some(Page::Settings)
        } else {
            None
        }
    }

    /// The serial of `page`, if it is open.
    pub fn serial(&self, page: Page) -> Option<u64> {
        match page {
            Page::Home => self.home,
            Page::Pending => None,
            Page::Settings => self.settings,
        }
    }

    /// The serial of `page`, opening it first when it is not; true when
    /// this call opened it.
    pub fn open(&mut self, page: Page) -> (u64, bool) {
        if let Some(serial) = self.serial(page) {
            return (serial, false);
        }
        self.serial += 1;
        let serial = self.serial;
        match page {
            Page::Home => self.home = Some(serial),
            Page::Pending => {
                self.pending.insert(serial, None);
            }
            Page::Settings => self.settings = Some(serial),
        }
        (serial, true)
    }

    /// Titles a session that is being made by its message.
    pub fn title_pending(&mut self, serial: u64, title: Option<&str>) {
        if let Some(kept) = self.pending.get_mut(&serial) {
            *kept = title.map(str::to_owned);
        }
    }

    /// The words of the tab of page `serial`.
    pub fn title(&self, serial: u64) -> Option<&str> {
        let label = self.kind(serial)?.label();
        Some(match self.pending.get(&serial) {
            Some(Some(title)) => title,
            _ => label,
        })
    }

    pub fn close_pending(&mut self, serial: u64) {
        self.pending.remove(&serial);
    }

    /// Forgets `page`; returns the serial it had.
    pub fn close(&mut self, page: Page) -> Option<u64> {
        match page {
            Page::Home => self.home.take(),
            Page::Pending => None,
            Page::Settings => self.settings.take(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_of_each_with_serials_never_reused() {
        let mut pages = Pages::default();
        let (home, created) = pages.open(Page::Home);
        assert!(created);
        assert_eq!(pages.open(Page::Home), (home, false));
        let (settings, _) = pages.open(Page::Settings);
        assert_ne!(home, settings);
        assert_eq!(pages.kind(settings), Some(Page::Settings));
        assert_eq!(pages.close(Page::Home), Some(home));
        assert_eq!(pages.kind(home), None);
        let (again, created) = pages.open(Page::Home);
        assert!(created && again != home && again != settings);
    }
}
