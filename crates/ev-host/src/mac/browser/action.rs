//! Fixed scripts for the bundled review document. Arguments use `WebKit`'s
//! typed binding and values leave this module only after the lease check.

use std::rc::Rc;

use block2::RcBlock;
use objc2::MainThreadOnly;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_foundation::{NSArray, NSDictionary, NSError, NSString};
use objc2_web_kit::WKContentWorld;

use super::super::guard::{guard, try_appkit};
use super::{State, Tab};
use crate::{
    BROWSER_REVIEW_URL, BrowserControl, BrowserControlKind, BrowserElementRef, BrowserError,
    BrowserReply, BrowserSnapshot,
};

const NOTE: u32 = 1;
const APPLY: u32 = 2;
const NOTE_LIMIT: usize = 240;

const SNAPSHOT: &str = r"
const field = document.querySelector('input#note');
const button = document.querySelector('button#apply');
const result = document.querySelector('output#result');
const source = document.querySelector('#source');
if (!field || !button || !result || !source) throw Error('Fixture unavailable');
return [document.title.slice(0, 128), result.textContent.slice(0, 240),
        source.textContent.slice(0, 32)];
";
const FILL: &str = r"
const field = document.querySelector('input#note');
if (!field) throw Error('Field unavailable');
field.value = text;
field.dispatchEvent(new Event('input', { bubbles: true }));
return 'changed';
";
const CLICK: &str = r"
const button = document.querySelector('button#apply');
if (!button || button.disabled) throw Error('Button unavailable');
button.click();
return 'changed';
";

pub(super) enum Action {
    Snapshot,
    Fill(BrowserElementRef, String),
    Click(BrowserElementRef),
}

impl Action {
    fn body(&self) -> &str {
        match self {
            Self::Snapshot => SNAPSHOT,
            Self::Fill(..) => FILL,
            Self::Click(_) => CLICK,
        }
    }

    fn target(&self) -> Result<Option<u64>, BrowserError> {
        match self {
            Self::Snapshot => Ok(None),
            Self::Fill(target, text) if target.element == NOTE => {
                if text.encode_utf16().take(NOTE_LIMIT + 1).count() > NOTE_LIMIT
                    || text.chars().any(char::is_control)
                {
                    return Err(BrowserError::InvalidInput);
                }
                Ok(Some(target.document))
            }
            Self::Click(target) if target.element == APPLY => Ok(Some(target.document)),
            _ => Err(BrowserError::Stale),
        }
    }

    fn arguments(&self) -> Option<Retained<NSDictionary<NSString, AnyObject>>> {
        let Self::Fill(_, text) = self else {
            return None;
        };
        let key = NSString::from_str("text");
        let value = NSString::from_str(text);
        Some(NSDictionary::from_slices(&[&*key], &[&value]))
    }
}

impl Tab {
    pub(super) fn run(&self, request: u64, action: &Action) -> Result<(), BrowserError> {
        self.require_ready()?;
        let ticket = self
            .state
            .lease
            .borrow_mut()
            .begin(request, action.target()?)?;
        let is_snapshot = matches!(action, Action::Snapshot);
        let body = NSString::from_str(action.body());
        let arguments = action.arguments();
        let state = Rc::downgrade(&self.state);
        let done = RcBlock::new(move |value: *mut AnyObject, error: *mut NSError| {
            guard(|| {
                let Some(state) = state.upgrade() else {
                    return;
                };
                if !state.lease.borrow_mut().finish(ticket) {
                    return;
                }
                // SAFETY: WebKit lends this Objective-C result through
                // the completion callback on the main thread.
                let value = unsafe { Retained::retain(value) };
                let result = decode(&state, ticket.document, is_snapshot, value, error.is_null());
                state.notify_reply(ticket, result);
            });
        });
        let dispatched = try_appkit("browser fixture action", || {
            // SAFETY: WebKit copies the fresh completion block, uses the
            // named world on the main thread, and expects NSString values.
            unsafe {
                let world =
                    WKContentWorld::worldWithName(&NSString::from_str("EvReview"), self.view.mtm());
                self.view
                    .callAsyncJavaScript_arguments_inFrame_inContentWorld_completionHandler(
                        &body,
                        arguments.as_deref(),
                        None,
                        &world,
                        Some(&done),
                    );
            }
        })
        .is_some();
        if !dispatched {
            self.state.lease.borrow_mut().finish(ticket);
            return Err(BrowserError::ExecutionFailed);
        }
        Ok(())
    }
}

fn decode(
    state: &State,
    document: u64,
    snapshot: bool,
    value: Option<Retained<AnyObject>>,
    success: bool,
) -> Result<BrowserReply, BrowserError> {
    let value = value
        .filter(|_| success)
        .ok_or(BrowserError::ExecutionFailed)?;
    if !snapshot {
        return value
            .downcast::<NSString>()
            .ok()
            .filter(|value| value == &NSString::from_str("changed"))
            .map(|_| BrowserReply::Changed)
            .ok_or(BrowserError::ExecutionFailed);
    }

    let fields = value
        .downcast::<NSArray<AnyObject>>()
        .ok()
        .filter(|array| array.count() == 3)
        .ok_or(BrowserError::ExecutionFailed)?;
    let title = read_text(&fields, 0, 128)?;
    let text = read_text(&fields, 1, NOTE_LIMIT)?;
    let source = read_text(&fields, 2, 32)?;
    let text = if source.is_empty() {
        text
    } else {
        format!("{text}\n{source}")
    };
    state.lease.borrow_mut().observed();
    Ok(BrowserReply::Snapshot(BrowserSnapshot {
        document,
        url: BROWSER_REVIEW_URL,
        title,
        text,
        controls: [
            BrowserControl {
                target: BrowserElementRef {
                    document,
                    element: NOTE,
                },
                kind: BrowserControlKind::Fill,
                name: "Review note",
            },
            BrowserControl {
                target: BrowserElementRef {
                    document,
                    element: APPLY,
                },
                kind: BrowserControlKind::Click,
                name: "Apply note",
            },
        ],
    }))
}

fn read_text(
    array: &NSArray<AnyObject>,
    index: usize,
    limit: usize,
) -> Result<String, BrowserError> {
    let value = array
        .objectAtIndex(index)
        .downcast::<NSString>()
        .ok()
        .filter(|value| value.length() <= limit)
        .ok_or(BrowserError::ExecutionFailed)?;
    Ok(value
        .to_string()
        .chars()
        .filter(|c| !c.is_control())
        .collect())
}
