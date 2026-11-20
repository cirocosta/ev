//! Native focus and shortcuts only for windows with browser views.

use std::ptr::{self, NonNull};

use block2::RcBlock;
use dispatch2::DispatchQueue;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Sel};
use objc2::{DefinedClass, MainThreadOnly, Message, sel};
use objc2_app_kit::{
    NSApplication, NSEvent, NSEventMask, NSEventModifierFlags, NSEventType, NSView, NSWindow,
};
use objc2_foundation::NSObjectProtocol;

use super::super::app::{Queued, post};
use super::super::guard::guard;
use super::super::view::EvView;
use super::{BrowserRoot, BrowserView};
use crate::{BrowserEvent, BrowserEventKind, BrowserShortcut, Event};

pub(super) struct Monitor(Retained<AnyObject>);

impl Monitor {
    pub(super) fn install(root: &BrowserRoot) -> Option<Self> {
        let root = root.retain();
        let handle = RcBlock::new(move |event: NonNull<NSEvent>| {
            guard(|| {
                // SAFETY: AppKit lends the event for this synchronous call.
                let current = unsafe { event.as_ref() };
                let Some(window) = root.window() else {
                    return event.as_ptr();
                };
                if current.windowNumber() != window.windowNumber() {
                    return event.as_ptr();
                }
                if current.r#type() == NSEventType::LeftMouseDown {
                    let pos = current.locationInWindow();
                    // SAFETY: the root and its live AppKit hierarchy are
                    // owned on this main thread for the monitor callback.
                    let point = unsafe { root.superview() }
                        .map_or(pos, |view| view.convertPoint_fromView(pos, None));
                    if let Some(browser) = root.hitTest(point).and_then(browser_ancestor)
                        && !browser.ivars().lease.borrow().permitted()
                    {
                        send(&browser, BrowserEventKind::Focused);
                    }
                    return event.as_ptr();
                }
                let Some(shortcut) = shortcut(current) else {
                    return event.as_ptr();
                };
                if !window.isKeyWindow() {
                    return event.as_ptr();
                }
                let Some(responder) = window
                    .firstResponder()
                    .and_then(|r| r.downcast::<NSView>().ok())
                else {
                    return event.as_ptr();
                };
                let Some(browser) = browser_ancestor(responder.clone()) else {
                    return event.as_ptr();
                };
                if browser.ivars().lease.borrow().permitted()
                    || browser.isHiddenOrHasHiddenAncestor()
                {
                    return ptr::null_mut();
                }
                match shortcut {
                    Shortcut::Toolbar(key) => send(&browser, BrowserEventKind::Shortcut(key)),
                    Shortcut::Edit(action) => {
                        if !responder.respondsToSelector(action) {
                            return event.as_ptr();
                        }
                        // SAFETY: the verified web responder implements this standard edit action.
                        let handled = unsafe {
                            NSApplication::sharedApplication(root.mtm()).sendAction_to_from(
                                action,
                                Some(&responder),
                                None,
                            )
                        };
                        if !handled {
                            return event.as_ptr();
                        }
                    }
                    action @ (Shortcut::Undo | Shortcut::Redo) => {
                        let Some(manager) = browser.ivars().undo.get() else {
                            return event.as_ptr();
                        };
                        match action {
                            Shortcut::Undo if manager.canUndo() => manager.undo(),
                            Shortcut::Redo if manager.canRedo() => manager.redo(),
                            _ => return event.as_ptr(),
                        }
                    }
                }
                ptr::null_mut()
            })
        });
        // SAFETY: the block returns only the borrowed event or null to
        // consume a recognized browser shortcut.
        unsafe {
            NSEvent::addLocalMonitorForEventsMatchingMask_handler(
                NSEventMask::LeftMouseDown | NSEventMask::KeyDown,
                &handle,
            )
        }
        .map(Self)
    }
}

impl Drop for Monitor {
    fn drop(&mut self) {
        // SAFETY: this is the retained token from installing the monitor.
        unsafe { NSEvent::removeMonitor(&self.0) };
    }
}

fn browser_ancestor(mut view: Retained<NSView>) -> Option<Retained<BrowserView>> {
    loop {
        match view.downcast::<BrowserView>() {
            Ok(browser) => return Some(browser),
            // SAFETY: the live view hierarchy is traversed on the main
            // thread, and the returned parent is retained.
            Err(parent) => view = unsafe { parent.superview() }?,
        }
    }
}

fn focused_browser(window: &NSWindow) -> Option<Retained<BrowserView>> {
    browser_ancestor(window.firstResponder()?.downcast::<NSView>().ok()?)
}

pub(in crate::mac) fn focused_from_canvas(canvas: &EvView) -> bool {
    canvas
        .window()
        .as_deref()
        .and_then(focused_browser)
        .is_some()
}

pub(in crate::mac) fn restore_canvas(canvas: &EvView) {
    if let Some(window) = canvas.window()
        && focused_browser(&window).is_some()
    {
        window.makeFirstResponder(Some(canvas));
    }
}

enum Shortcut {
    Toolbar(BrowserShortcut),
    Edit(Sel),
    Undo,
    Redo,
}

fn shortcut(event: &NSEvent) -> Option<Shortcut> {
    let navigation = NSEventModifierFlags::Command
        | NSEventModifierFlags::Control
        | NSEventModifierFlags::Option
        | NSEventModifierFlags::Shift;
    let modifiers = event.modifierFlags() & navigation;
    let command = NSEventModifierFlags::Command;
    let shifted = modifiers == (command | NSEventModifierFlags::Shift);
    if modifiers != command && !shifted {
        return None;
    }
    let key = event.charactersIgnoringModifiers()?.to_string();
    if shifted {
        return matches!(key.as_str(), "z" | "Z").then_some(Shortcut::Redo);
    }
    Some(match key.as_str() {
        "l" | "L" => Shortcut::Toolbar(BrowserShortcut::Address),
        "[" => Shortcut::Toolbar(BrowserShortcut::Back),
        "]" => Shortcut::Toolbar(BrowserShortcut::Forward),
        "r" | "R" => Shortcut::Toolbar(BrowserShortcut::Reload),
        "a" | "A" => Shortcut::Edit(sel!(selectAll:)),
        "c" | "C" => Shortcut::Edit(sel!(copy:)),
        "v" | "V" => Shortcut::Edit(sel!(paste:)),
        "x" | "X" => Shortcut::Edit(sel!(cut:)),
        "z" | "Z" => Shortcut::Undo,
        _ => return None,
    })
}

fn send(view: &BrowserView, kind: BrowserEventKind) {
    let state = view.ivars();
    let (window, id) = (state.window, state.id);
    // queue after AppKit has made the clicked page its native responder.
    DispatchQueue::main().exec_async(move || {
        post(Queued::Event(
            window,
            Event::Browser(BrowserEvent { id, kind }),
        ));
    });
}
