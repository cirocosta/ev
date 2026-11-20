//! Navigation policy for viewer-owned browser tabs.

use objc2::rc::Retained;
use objc2_foundation::{NSHTTPURLResponse, NSString, NSURL, NSURLRequest};
use objc2_web_kit::{
    WKNavigation, WKNavigationAction, WKNavigationResponse, WKNavigationType, WKWebView,
};

use super::notebook::Page;
use super::{Phase, State, Tab, Ticket};
use crate::{
    BROWSER_BLANK_URL, BROWSER_REVIEW_URL, BrowserError, BrowserEventKind, BrowserHistory,
    BrowserNavigation, BrowserNotice,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::mac) enum Mode {
    Review,
    Private,
}

impl Mode {
    pub(in crate::mac) fn for_open(url: &str) -> Result<Self, BrowserError> {
        match url {
            BROWSER_REVIEW_URL => Ok(Self::Review),
            BROWSER_BLANK_URL => Ok(Self::Private),
            _ => Err(BrowserError::OriginDenied),
        }
    }
}

pub(super) fn private_action(action: &WKNavigationAction) -> bool {
    // SAFETY: WebKit lends a live action within the policy callback.
    unsafe {
        action.targetFrame().is_some()
            && !action.shouldPerformDownload()
            && action
                .request()
                .URL()
                .is_some_and(|url| address_allowed(&url))
    }
}

pub(super) fn private_action_notice(action: &WKNavigationAction) -> Option<BrowserNotice> {
    // SAFETY: WebKit lends the action throughout the policy callback.
    unsafe {
        // Scripted anchor activations can report LinkActivated without a mouse button.
        if action.navigationType() != WKNavigationType::LinkActivated || action.buttonNumber() == 0
        {
            return None;
        }
        if action.shouldPerformDownload() {
            Some(BrowserNotice::Download)
        } else if action.targetFrame().is_none() {
            Some(BrowserNotice::NewWindow)
        } else {
            None
        }
    }
}

pub(super) fn private_response(response: &WKNavigationResponse) -> bool {
    // SAFETY: WebKit lends a live response within the policy callback.
    let url_response = unsafe {
        if !response.canShowMIMEType() {
            return false;
        }
        response.response()
    };
    if !url_response.URL().is_some_and(|url| address_allowed(&url)) {
        return false;
    }
    url_response
        .downcast::<NSHTTPURLResponse>()
        .map_or(true, |http| {
            http.valueForHTTPHeaderField(&NSString::from_str("Content-Disposition"))
                .is_none_or(|value| {
                    !value
                        .to_string()
                        .split(';')
                        .next()
                        .is_some_and(|kind| kind.trim().eq_ignore_ascii_case("attachment"))
                })
        })
}

pub(super) fn review_action(state: &State, action: &WKNavigationAction) -> bool {
    // SAFETY: WebKit lends a live action for this policy callback.
    unsafe {
        let allowed = match action.navigationType() {
            WKNavigationType::LinkActivated => {
                state.phase.get() == Phase::Ready && !state.agent_input.get()
            }
            WKNavigationType::Other | WKNavigationType::BackForward | WKNavigationType::Reload => {
                state.phase.get() == Phase::Loading
            }
            _ => false,
        };
        allowed
            && action
                .targetFrame()
                .is_some_and(|frame| frame.isMainFrame())
            && !action.shouldPerformDownload()
            && action
                .request()
                .URL()
                .as_deref()
                .and_then(Page::from_url)
                .is_some()
    }
}

pub(super) fn review_response(response: &WKNavigationResponse) -> bool {
    // SAFETY: WebKit lends a live response for this policy callback.
    unsafe {
        response.isForMainFrame()
            && response.canShowMIMEType()
            && response
                .response()
                .URL()
                .as_deref()
                .and_then(Page::from_url)
                .is_some()
    }
}

fn address_allowed(url: &NSURL) -> bool {
    if url
        .absoluteString()
        .is_some_and(|url| url == NSString::from_str(BROWSER_BLANK_URL))
    {
        return true;
    }
    url.scheme().is_some_and(|scheme| {
        let scheme = scheme.to_string();
        scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https")
    }) && url.host().is_some_and(|host| host.length() != 0)
        && url.user().is_none()
        && url.password().is_none()
}

fn address(value: &str) -> Result<Retained<NSURL>, BrowserError> {
    if value.len() > 4096 || value.chars().any(char::is_control) {
        return Err(BrowserError::InvalidInput);
    }
    NSURL::URLWithString(&NSString::from_str(value))
        .filter(|url| address_allowed(url))
        .ok_or(BrowserError::OriginDenied)
}

pub(super) fn show_location(state: &State, web: &WKWebView, loading: bool) {
    // SAFETY: all getters are on the live main-thread view.
    let location = unsafe {
        let (url, title) = match state.mode {
            Mode::Review => {
                let page = state.page.get();
                (page.address().to_owned(), page.title().to_owned())
            }
            Mode::Private => (
                web.URL()
                    .and_then(|url| url.absoluteString())
                    .map_or_else(|| BROWSER_BLANK_URL.to_owned(), |url| text_of(&url, 4096)),
                web.title()
                    .map_or_else(String::new, |title| text_of(&title, 256)),
            ),
        };
        BrowserNavigation {
            url,
            title,
            loading,
            can_go_back: web.canGoBack(),
            can_go_forward: web.canGoForward(),
        }
    };
    state.notify(BrowserEventKind::Navigation(location));
}

fn text_of(value: &NSString, limit: usize) -> String {
    if value.length() > limit {
        return String::new();
    }
    value
        .to_string()
        .chars()
        .filter(|c| !c.is_control())
        .collect()
}

pub(super) fn load_page(web: &WKWebView, page: Page) -> Option<Retained<WKNavigation>> {
    let url = NSURL::URLWithString(&NSString::from_str(page.address()))?;
    let request = NSURLRequest::requestWithURL(&url);
    // SAFETY: the live view has the fixed scheme handler and navigation policy.
    unsafe { web.loadRequest(&request) }
}

fn history_available(web: &WKWebView, movement: BrowserHistory) -> bool {
    // SAFETY: reads the current history of a live main-thread view.
    unsafe {
        match movement {
            BrowserHistory::Back => web.canGoBack(),
            BrowserHistory::Forward => web.canGoForward(),
            BrowserHistory::Reload => true,
        }
    }
}

fn traverse(web: &WKWebView, movement: BrowserHistory) -> Option<Retained<WKNavigation>> {
    // SAFETY: WebKit owns the live history and checks the navigation policy.
    unsafe {
        match movement {
            BrowserHistory::Back => web.goBack(),
            BrowserHistory::Forward => web.goForward(),
            BrowserHistory::Reload => web.reload(),
        }
    }
}

impl Tab {
    pub(super) fn navigate(&self, url: &str) -> Result<(), BrowserError> {
        self.require_private()?;
        let url = address(url)?;
        let request = NSURLRequest::requestWithURL(&url);
        // SAFETY: the view is live and the URL has passed the private policy.
        let nav = unsafe { self.view.loadRequest(&request) };
        self.state.track_navigation(nav, None)
    }

    pub(super) fn navigate_history(&self, movement: BrowserHistory) -> Result<(), BrowserError> {
        if self.state.mode == Mode::Review {
            if self.state.agent_input.get() {
                return Err(BrowserError::Denied);
            }
            if movement == BrowserHistory::Reload && self.state.phase.get() == Phase::Failed {
                self.require_visible()?;
                let nav = traverse(&self.view, movement)
                    .or_else(|| load_page(&self.view, self.state.page.get()));
                return self.state.track_navigation(nav, None);
            }
            self.require_ready()?;
        }
        if !history_available(&self.view, movement) {
            return Ok(());
        }
        self.state
            .track_navigation(traverse(&self.view, movement), None)
    }

    pub(super) fn agent_history(
        &self,
        request: u64,
        document: u64,
        movement: BrowserHistory,
    ) -> Result<(), BrowserError> {
        if self.state.mode != Mode::Review {
            return Err(BrowserError::OriginDenied);
        }
        self.require_ready()?;
        if !history_available(&self.view, movement) {
            return Err(BrowserError::InvalidInput);
        }
        let ticket = self
            .state
            .lease
            .borrow_mut()
            .begin(request, Some(document))?;
        let result = self
            .state
            .track_navigation(traverse(&self.view, movement), Some(ticket));
        if result.is_err() {
            self.state.lease.borrow_mut().finish(ticket);
        }
        result
    }

    pub(super) fn open_home(&self, request: u64) -> Result<(), BrowserError> {
        if self.state.mode != Mode::Review {
            return Err(BrowserError::OriginDenied);
        }
        self.require_ready()?;
        let ticket = self.state.lease.borrow_mut().begin(request, None)?;
        if matches!(self.state.page.get(), Page::Home) {
            self.state.lease.borrow_mut().finish(ticket);
            self.state.notify_reply(
                ticket,
                Ok(crate::BrowserReply::Opened {
                    document: ticket.document,
                }),
            );
            return Ok(());
        }
        let result = self
            .state
            .track_navigation(load_page(&self.view, Page::Home), Some(ticket));
        if result.is_err() {
            self.state.lease.borrow_mut().finish(ticket);
        }
        result
    }

    fn require_private(&self) -> Result<(), BrowserError> {
        if self.state.mode == Mode::Private {
            Ok(())
        } else {
            Err(BrowserError::OriginDenied)
        }
    }
}

impl State {
    pub(super) fn track_navigation(
        &self,
        nav: Option<Retained<WKNavigation>>,
        ticket: Option<Ticket>,
    ) -> Result<(), BrowserError> {
        let nav = nav.ok_or(BrowserError::OpenFailed)?;
        *self.navigation.borrow_mut() = Some(nav);
        self.navigation_ticket.set(ticket);
        self.phase.set(Phase::Loading);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_addresses_require_http_or_https_without_credentials() {
        for url in [
            "https://example.test/",
            "http://127.0.0.1:8080/",
            "about:blank",
        ] {
            assert!(address(url).is_ok(), "{url}");
        }
        for url in [
            "file:///etc/hosts",
            "javascript:alert(1)",
            "https://user:pass@example.test/",
            "mailto:test@example.test",
            "ev-browser://review",
        ] {
            assert_eq!(address(url), Err(BrowserError::OriginDenied), "{url}");
        }
    }
}
