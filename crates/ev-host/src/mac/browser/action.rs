//! Dispatches bounded typed operations in the review document's isolated world.

use std::cell::{Cell, RefCell};
use std::ptr::NonNull;
use std::rc::Rc;
use std::time::{Duration, Instant};

use block2::RcBlock;
use objc2::rc::{Retained, Weak};
use objc2::runtime::AnyObject;
use objc2_foundation::{
    NSArray, NSDictionary, NSError, NSNumber, NSRunLoop, NSRunLoopCommonModes, NSString, NSTimer,
};

use super::super::guard::{guard, try_appkit};
use super::lease::Ticket;
use super::notebook::Page;
use super::{BrowserView, Phase, State, Tab, navigation};
use crate::{
    BrowserControl, BrowserControlKind, BrowserDirection, BrowserElementRef, BrowserError,
    BrowserReply, BrowserSnapshot,
};

const DOM_SCRIPT: &str = include_str!("dom.js");
const INPUT_LIMIT: usize = 240;
const TEXT_LIMIT: usize = 1024;
const LABEL_LIMIT: usize = 80;
const CONTROL_LIMIT: usize = 32;
const OPTION_LIMIT: usize = 16;
const WAIT_INTERVAL: Duration = Duration::from_millis(100);

pub(super) enum Action {
    Snapshot,
    Read(BrowserElementRef),
    Fill(BrowserElementRef, String),
    Click(BrowserElementRef),
    Wait(BrowserElementRef, Option<String>, u32),
    Select(BrowserElementRef, String),
    Scroll(u64, BrowserDirection, u16),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ExpectedReply {
    Snapshot,
    Read,
    Click,
    Scrolled,
    Changed,
}

#[derive(Default)]
struct Parameters<'a> {
    operation: &'static str,
    element: u32,
    text: &'a str,
    direction: &'static str,
    amount: u16,
}

impl Action {
    fn expected_reply(&self) -> ExpectedReply {
        match self {
            Self::Snapshot => ExpectedReply::Snapshot,
            Self::Read(_) | Self::Wait(..) => ExpectedReply::Read,
            Self::Click(_) => ExpectedReply::Click,
            Self::Scroll(..) => ExpectedReply::Scrolled,
            _ => ExpectedReply::Changed,
        }
    }

    fn arguments(&self, document: u64) -> Retained<NSDictionary<NSString, AnyObject>> {
        let params = match self {
            Self::Snapshot => Parameters {
                operation: "snapshot",
                ..Parameters::default()
            },
            Self::Read(target) => params("read", *target),
            Self::Fill(target, text) => Parameters {
                text,
                ..params("fill", *target)
            },
            Self::Click(target) => params("click", *target),
            Self::Wait(target, text, _) => Parameters {
                text: text.as_deref().unwrap_or_default(),
                ..params("wait", *target)
            },
            Self::Select(target, text) => Parameters {
                text,
                ..params("select", *target)
            },
            Self::Scroll(_, direction, amount) => Parameters {
                operation: "scroll",
                direction: match direction {
                    BrowserDirection::Up => "up",
                    BrowserDirection::Down => "down",
                    BrowserDirection::Left => "left",
                    BrowserDirection::Right => "right",
                },
                amount: *amount,
                ..Parameters::default()
            },
        };
        let lease = NSString::from_str(&document.to_string());
        let operation = NSString::from_str(params.operation);
        let element = NSNumber::numberWithUnsignedInt(params.element);
        let text = NSString::from_str(params.text);
        let direction = NSString::from_str(params.direction);
        let amount = NSNumber::numberWithUnsignedShort(params.amount);
        let keys = [
            "lease",
            "operation",
            "element",
            "text",
            "direction",
            "amount",
        ]
        .map(NSString::from_str);
        NSDictionary::from_slices(
            &keys.each_ref().map(|key| &**key),
            &[&lease, &operation, &element, &text, &direction, &amount],
        )
    }

    fn document(&self) -> Result<Option<u64>, BrowserError> {
        let target = match self {
            Self::Snapshot => return Ok(None),
            Self::Read(target) | Self::Click(target) => target,
            Self::Fill(target, text) if valid_text(text, INPUT_LIMIT) => target,
            Self::Select(target, text) if !text.is_empty() && valid_text(text, LABEL_LIMIT) => {
                target
            }
            Self::Wait(target, text, timeout)
                if (1..=5000).contains(timeout)
                    && text
                        .as_deref()
                        .is_none_or(|text| !text.is_empty() && valid_text(text, LABEL_LIMIT)) =>
            {
                target
            }
            Self::Scroll(document, _, amount) if (1..=10_000).contains(amount) => {
                return Ok(Some(*document));
            }
            _ => return Err(BrowserError::InvalidInput),
        };
        if target.element == 0 {
            return Err(BrowserError::Stale);
        }
        Ok(Some(target.document))
    }
}

fn params(operation: &'static str, target: BrowserElementRef) -> Parameters<'static> {
    Parameters {
        operation,
        element: target.element,
        ..Parameters::default()
    }
}

fn valid_text(text: &str, units: usize) -> bool {
    text.encode_utf16().take(units + 1).count() <= units && !text.chars().any(char::is_control)
}

impl Tab {
    pub(super) fn run(&self, request: u64, action: &Action) -> Result<(), BrowserError> {
        self.require_ready()?;
        let ticket = self
            .state
            .lease
            .borrow_mut()
            .begin(request, action.document()?)?;
        let evaluation = Rc::new(Evaluation {
            state: Rc::clone(&self.state),
            view: Weak::new(&self.view),
            ticket,
            arguments: action.arguments(ticket.document),
            expected: action.expected_reply(),
            polling: Cell::new(false),
            timer: RefCell::new(None),
            until: match action {
                Action::Wait(_, _, timeout) => {
                    Some(Instant::now() + Duration::from_millis(u64::from(*timeout)))
                }
                _ => None,
            },
        });
        let result = evaluation.dispatch();
        if result.is_err() {
            self.state.lease.borrow_mut().finish(ticket);
        } else if let Some(until) = evaluation.until
            && evaluation.active()
        {
            evaluation.arm_timer(until);
        }
        result
    }
}

struct Evaluation {
    state: Rc<State>,
    view: Weak<BrowserView>,
    ticket: Ticket,
    arguments: Retained<NSDictionary<NSString, AnyObject>>,
    expected: ExpectedReply,
    until: Option<Instant>,
    polling: Cell<bool>,
    timer: RefCell<Option<Retained<NSTimer>>>,
}

impl Evaluation {
    fn active(&self) -> bool {
        self.state.lease.borrow().pending_matches(self.ticket)
    }

    fn dispatch(self: &Rc<Self>) -> Result<(), BrowserError> {
        if !self.active() {
            return Err(BrowserError::Stale);
        }
        let view = self.visible_view()?;
        let world = self
            .state
            .world
            .as_deref()
            .ok_or(BrowserError::OriginDenied)?;
        self.polling.set(true);
        let evaluation = Rc::clone(self);
        let done = RcBlock::new(move |value: *mut AnyObject, error: *mut NSError| {
            guard(|| {
                // SAFETY: WebKit lends the result for this main-thread callback.
                let value = unsafe { Retained::retain(value) };
                evaluation.completed(value.filter(|_| error.is_null()));
            });
        });
        try_appkit("browser fixture action", || {
            // SAFETY: fixed source with typed bindings in an isolated main-frame
            // world. WebKit copies the completion block.
            unsafe {
                view.callAsyncJavaScript_arguments_inFrame_inContentWorld_completionHandler(
                    &NSString::from_str(DOM_SCRIPT),
                    Some(&self.arguments),
                    None,
                    world,
                    Some(&done),
                );
            }
        })
        .ok_or(BrowserError::ExecutionFailed)
    }

    fn completed(&self, value: Option<Retained<AnyObject>>) {
        self.polling.set(false);
        if !self.active() {
            self.stop_timer();
            return;
        }
        if self
            .until
            .is_some_and(|deadline| Instant::now() >= deadline)
        {
            self.finish(Err(BrowserError::TimedOut));
            return;
        }
        if self.until.is_some()
            && value
                .as_deref()
                .and_then(AnyObject::downcast_ref::<NSString>)
                .is_some_and(|value| value == &*NSString::from_str("pending"))
        {
            return;
        }
        if self.expected == ExpectedReply::Click
            && let Some(page) = value.as_deref().and_then(link_page)
        {
            if let Err(error) = self.open_link(page) {
                self.finish(Err(error));
            }
            return;
        }
        let result = value
            .ok_or(BrowserError::ExecutionFailed)
            .and_then(|value| decode(&self.state, self.ticket.document, self.expected, value));
        self.finish(result);
    }

    fn open_link(&self, page: Page) -> Result<(), BrowserError> {
        let view = self.visible_view()?;
        if self.state.phase.get() != Phase::Ready {
            return Err(BrowserError::OutcomeUnknown);
        }
        self.state
            .track_navigation(navigation::load_page(&view, page), Some(self.ticket))
    }

    fn visible_view(&self) -> Result<Retained<BrowserView>, BrowserError> {
        self.view
            .load()
            .filter(|view| {
                !view.isHiddenOrHasHiddenAncestor()
                    && view
                        .window()
                        .is_some_and(|window| window.isVisible() && !window.isMiniaturized())
            })
            .ok_or(BrowserError::OutcomeUnknown)
    }

    fn arm_timer(self: &Rc<Self>, until: Instant) {
        let delay = until
            .saturating_duration_since(Instant::now())
            .min(WAIT_INTERVAL);
        let evaluation = Rc::clone(self);
        let fire = RcBlock::new(move |_timer: NonNull<NSTimer>| {
            guard(|| {
                if !evaluation.active() {
                    // no read starts after takeover, hide, or close.
                    evaluation.stop_timer();
                } else if Instant::now() >= until {
                    evaluation.finish(Err(BrowserError::TimedOut));
                } else if !evaluation.polling.get()
                    && let Err(error) = evaluation.dispatch()
                {
                    evaluation.finish(Err(error));
                }
            });
        });
        // SAFETY: the timer is on the WebKit main run loop. Completion or
        // cancellation invalidates it and releases its evaluation.
        unsafe {
            let timer =
                NSTimer::timerWithTimeInterval_repeats_block(delay.as_secs_f64(), true, &fire);
            NSRunLoop::currentRunLoop().addTimer_forMode(&timer, NSRunLoopCommonModes);
            *self.timer.borrow_mut() = Some(timer);
        }
    }

    fn stop_timer(&self) {
        let timer = self.timer.borrow_mut().take();
        if let Some(timer) = timer {
            timer.invalidate();
        }
    }

    fn finish(&self, result: Result<BrowserReply, BrowserError>) {
        self.stop_timer();
        let current = self.state.lease.borrow_mut().finish(self.ticket);
        if current {
            self.state.notify_reply(self.ticket, result);
        }
    }
}

fn link_page(value: &AnyObject) -> Option<Page> {
    let fields = value.downcast_ref::<NSArray<AnyObject>>()?;
    if fields.count() != 2 || read_text(fields.objectAtIndex(0), 8).ok()? != "open" {
        return None;
    }
    let address = fields.objectAtIndex(1).downcast::<NSString>().ok()?;
    if address.length() > 64 {
        return None;
    }
    Page::parse(&address.to_string())
}

fn decode(
    state: &State,
    document: u64,
    expected: ExpectedReply,
    value: Retained<AnyObject>,
) -> Result<BrowserReply, BrowserError> {
    let value = match value.downcast::<NSString>() {
        Ok(status) if status.length() <= 16 => {
            return match status.to_string().as_str() {
                "changed" if matches!(expected, ExpectedReply::Changed | ExpectedReply::Click) => {
                    Ok(BrowserReply::Changed)
                }
                status @ ("edge" | "scrolled") if expected == ExpectedReply::Scrolled => {
                    Ok(BrowserReply::Scrolled {
                        moved: status == "scrolled",
                    })
                }
                "stale" => Err(BrowserError::Stale),
                "invalid" => Err(BrowserError::InvalidInput),
                _ => Err(BrowserError::ExecutionFailed),
            };
        }
        Ok(_) => return Err(BrowserError::ExecutionFailed),
        Err(value) => value,
    };
    let fields = array(value)?;
    if expected == ExpectedReply::Read
        && fields.count() == 2
        && read_text(fields.objectAtIndex(0), 8)? == "read"
    {
        return Ok(BrowserReply::Read {
            document,
            text: read_text(fields.objectAtIndex(1), LABEL_LIMIT)?,
        });
    }
    if expected != ExpectedReply::Snapshot || fields.count() != 3 {
        return Err(BrowserError::ExecutionFailed);
    }
    let title = read_text(fields.objectAtIndex(0), 128)?;
    let text = read_text(fields.objectAtIndex(1), TEXT_LIMIT)?;
    let controls = controls(fields.objectAtIndex(2), document)?;
    state.lease.borrow_mut().observed();
    Ok(BrowserReply::Snapshot(BrowserSnapshot {
        document,
        url: state.page.get().address(),
        title,
        text,
        controls,
    }))
}

fn controls(
    value: Retained<AnyObject>,
    document: u64,
) -> Result<Vec<BrowserControl>, BrowserError> {
    let fields = array(value)?;
    if fields.count() > CONTROL_LIMIT {
        return Err(BrowserError::ExecutionFailed);
    }
    fields
        .iter()
        .map(|value| control(value, document))
        .collect()
}

fn control(value: Retained<AnyObject>, document: u64) -> Result<BrowserControl, BrowserError> {
    let fields = array(value)?;
    if fields.count() != 4 {
        return Err(BrowserError::ExecutionFailed);
    }
    let element = fields
        .objectAtIndex(0)
        .downcast::<NSNumber>()
        .map_err(|_| BrowserError::ExecutionFailed)?
        .unsignedIntValue();
    if element == 0 {
        return Err(BrowserError::ExecutionFailed);
    }
    let kind = match read_text(fields.objectAtIndex(1), 8)?.as_str() {
        "fill" => BrowserControlKind::Fill,
        "click" => BrowserControlKind::Click,
        "select" => BrowserControlKind::Select,
        _ => return Err(BrowserError::ExecutionFailed),
    };
    let name = read_text(fields.objectAtIndex(2), LABEL_LIMIT)?;
    let options = array(fields.objectAtIndex(3))?;
    if options.count() > OPTION_LIMIT {
        return Err(BrowserError::ExecutionFailed);
    }
    let options = options
        .iter()
        .map(|item| read_text(item, LABEL_LIMIT))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(BrowserControl {
        target: BrowserElementRef { document, element },
        kind,
        name,
        options,
    })
}

fn array(value: Retained<AnyObject>) -> Result<Retained<NSArray<AnyObject>>, BrowserError> {
    value
        .downcast::<NSArray<AnyObject>>()
        .map_err(|_| BrowserError::ExecutionFailed)
}

fn read_text(value: Retained<AnyObject>, limit: usize) -> Result<String, BrowserError> {
    let value = value
        .downcast::<NSString>()
        .ok()
        .filter(|value| value.length() <= limit)
        .ok_or(BrowserError::ExecutionFailed)?;
    Ok(value
        .to_string()
        .chars()
        .filter(|c| !c.is_control() || *c == '\n')
        .collect())
}
