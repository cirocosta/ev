//! `WebKit` serves only bundled documents for the notebook's scheme.

use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2::{AnyThread, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_foundation::{
    NSData, NSError, NSObject, NSObjectProtocol, NSString, NSURL, NSURLResponse,
};
use objc2_web_kit::{WKURLSchemeHandler, WKURLSchemeTask, WKWebView, WKWebViewConfiguration};

use super::super::guard::guard;
use crate::BROWSER_REVIEW_URL;

#[derive(Clone, Copy)]
pub(super) enum Page {
    Home,
    Details,
}

impl Page {
    pub(super) fn parse(address: &str) -> Option<Self> {
        match address {
            BROWSER_REVIEW_URL => Some(Self::Home),
            "ev-browser://review/details" => Some(Self::Details),
            _ => None,
        }
    }

    pub(super) fn from_url(url: &NSURL) -> Option<Self> {
        Self::parse(&url.absoluteString()?.to_string())
    }

    pub(super) fn address(self) -> &'static str {
        match self {
            Self::Home => BROWSER_REVIEW_URL,
            Self::Details => "ev-browser://review/details",
        }
    }

    pub(super) fn title(self) -> &'static str {
        match self {
            Self::Home => "Review notebook",
            Self::Details => "Review details",
        }
    }

    fn html(self) -> &'static [u8] {
        match self {
            Self::Home => include_bytes!("../../../fixtures/browser-review.html"),
            Self::Details => include_bytes!("../../../fixtures/browser-review-details.html"),
        }
    }
}

define_class!(
    // SAFETY: stateless handler, installed for a single custom scheme on the main thread.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "EvNotebookScheme"]
    struct Scheme;

    // SAFETY: NSObjectProtocol has no safety requirements.
    unsafe impl NSObjectProtocol for Scheme {}

    // SAFETY: matches both WebKit selector signatures. Each request completes during its start callback.
    unsafe impl WKURLSchemeHandler for Scheme {
        #[unsafe(method(webView:startURLSchemeTask:))]
        fn start(&self, _view: &WKWebView, task: &ProtocolObject<dyn WKURLSchemeTask>) {
            guard(|| {
                // SAFETY: the active task is borrowed for this callback and has no asynchronous work.
                unsafe {
                    let request = task.request();
                    if let Some((url, page)) = request.URL().and_then(|url| {
                        let page = Page::from_url(&url)?;
                        Some((url, page))
                    }) {
                        let html = page.html();
                        #[cfg(feature = "native-measure")]
                        let animation;
                        #[cfg(feature = "native-measure")]
                        let html: &[u8] = if matches!(page, Page::Home)
                            && matches!(
                                std::env::var("EV_DESK_BROWSER_MEASURE").as_deref(),
                                Ok("animated" | "hidden")
                            ) {
                            animation = [
                                html,
                                include_bytes!("../../../fixtures/browser-motion.html").as_slice(),
                            ]
                            .concat();
                            &animation
                        } else {
                            html
                        };
                        let response = NSURLResponse::initWithURL_MIMEType_expectedContentLength_textEncodingName(
                            NSURLResponse::alloc(), &url, Some(&NSString::from_str("text/html")),
                            isize::try_from(html.len()).expect("small bundled fixture"),
                            Some(&NSString::from_str("utf-8")),
                        );
                        task.didReceiveResponse(&response);
                        task.didReceiveData(&NSData::with_bytes(html));
                        task.didFinish();
                    } else {
                        let error = NSError::errorWithDomain_code_userInfo(
                            &NSString::from_str("EvNotebook"),
                            1,
                            None,
                        );
                        task.didFailWithError(&error);
                    }
                }
            });
        }

        #[unsafe(method(webView:stopURLSchemeTask:))]
        fn stop(&self, _view: &WKWebView, _task: &ProtocolObject<dyn WKURLSchemeTask>) {}
    }
);

pub(super) fn install(config: &WKWebViewConfiguration, mtm: MainThreadMarker) {
    // SAFETY: WebKit retains the initialized handler for its previously unused custom scheme.
    unsafe {
        let scheme: Retained<Scheme> = msg_send![super(Scheme::alloc(mtm).set_ivars(())), init];
        config.setURLSchemeHandler_forURLScheme(
            Some(ProtocolObject::from_ref(&*scheme)),
            &NSString::from_str("ev-browser"),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notebook_scheme_serves_only_two_exact_addresses() {
        for address in [Page::Home.address(), Page::Details.address()] {
            let page = Page::parse(address).unwrap();
            assert_eq!(page.address(), address);
            assert!(
                std::str::from_utf8(page.html())
                    .unwrap()
                    .contains(page.title())
            );
        }
        for address in [
            "ev-browser://review/",
            "ev-browser://review/details?note=secret",
            "ev-browser://review/details#note",
            "ev-browser://other/details",
            "https://review/details",
        ] {
            assert!(Page::parse(address).is_none(), "{address}");
        }
    }
}
