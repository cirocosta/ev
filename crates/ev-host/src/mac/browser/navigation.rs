//! Navigation policy for viewer-owned browser tabs.

use objc2::rc::Retained;
use objc2_foundation::{NSHTTPURLResponse, NSString, NSURL, NSURLRequest};
use objc2_web_kit::{
    WKNavigation, WKNavigationAction, WKNavigationResponse, WKNavigationType, WKWebView,
};

use super::notebook::Page;
use super::{Phase, State, Tab};
use crate::{
    BROWSER_BLANK_URL, BROWSER_REVIEW_URL, BrowserError, BrowserEventKind, BrowserNavigation,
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
                state.phase.get() == Phase::Ready && !state.lease.borrow().permitted()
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

#[derive(Clone, Copy)]
pub(super) enum Move {
    Back,
    Forward,
    Reload,
}

pub(super) fn load_page(web: &WKWebView, page: Page) -> Option<Retained<WKNavigation>> {
    let url = NSURL::URLWithString(&NSString::from_str(page.address()))?;
    let request = NSURLRequest::requestWithURL(&url);
    // SAFETY: the live view has the fixed scheme handler and navigation policy.
    unsafe { web.loadRequest(&request) }
}

impl Tab {
    pub(super) fn navigate(&self, url: &str) -> Result<(), BrowserError> {
        self.require_private()?;
        let url = address(url)?;
        let request = NSURLRequest::requestWithURL(&url);
        // SAFETY: the view is live and the URL has passed the private policy.
        let nav = unsafe { self.view.loadRequest(&request) };
        self.track_navigation(nav)
    }

    pub(super) fn navigate_history(&self, direction: Move) -> Result<(), BrowserError> {
        if self.state.mode == Mode::Review {
            self.require_ready()?;
            if self.state.lease.borrow().permitted() {
                return Err(BrowserError::Denied);
            }
        }
        // SAFETY: WebKit owns the history of this live view. Every
        // resulting navigation still passes the delegate policy.
        let nav = unsafe {
            match direction {
                Move::Back if self.view.canGoBack() => self.view.goBack(),
                Move::Forward if self.view.canGoForward() => self.view.goForward(),
                Move::Reload => self.view.reload(),
                _ => return Ok(()),
            }
        };
        self.track_navigation(nav)
    }

    fn require_private(&self) -> Result<(), BrowserError> {
        if self.state.mode == Mode::Private {
            Ok(())
        } else {
            Err(BrowserError::OriginDenied)
        }
    }

    pub(super) fn track_navigation(
        &self,
        nav: Option<Retained<WKNavigation>>,
    ) -> Result<(), BrowserError> {
        let nav = nav.ok_or(BrowserError::OpenFailed)?;
        *self.state.navigation.borrow_mut() = Some(nav);
        self.state.phase.set(super::Phase::Loading);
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
