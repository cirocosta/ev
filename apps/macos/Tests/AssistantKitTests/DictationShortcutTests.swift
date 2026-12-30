import AppKit
import Carbon.HIToolbox
@testable import EvAssistant
import IOKit.hidsystem
import Testing

private let left: CGEventFlags = [.maskAlternate, .init(rawValue: UInt64(NX_DEVICELALTKEYMASK))]
private let right: CGEventFlags = [.maskAlternate, .init(rawValue: UInt64(NX_DEVICERALTKEYMASK))]

@Test func `only left Option and Space can take the shortcut`() {
    var keys = DictationKeys()
    let rejected: [CGEventFlags] = [
        [], .maskAlternate, right, [left, right], [left, .maskShift], [left, .maskControl],
        [left, .maskCommand], [left, .maskSecondaryFn],
    ]
    for flags in rejected {
        #expect(keys.handle(.keyDown, key: kVK_Space, flags: flags) == nil)
        #expect(keys.handle(.keyUp, key: kVK_Space) == nil)
    }
    #expect(keys.handle(.keyDown, key: kVK_Escape) == nil)
    #expect(keys.handle(.keyDown, key: kVK_Return, flags: left) == nil)
    #expect(keys.handle(.keyDown, key: kVK_Space, flags: left, repeated: true) == nil)
    #expect(keys.handle(.keyDown, key: kVK_Space, flags: left, busy: true) == nil)
    #expect(keys.handle(.keyUp, key: kVK_Space) == nil)
    #expect(keys.handle(.keyDown, key: kVK_Space, flags: left) == .begin)
    #expect(keys.handle(.keyDown, key: kVK_Space, flags: left, repeated: true) == .swallow)
    #expect(keys.handle(.keyUp, key: kVK_Space, flags: left) == .finish)
    #expect(keys.handle(.flagsChanged, key: kVK_Option) == nil)
}

@Test func `lifting Option finishes once and keeps the matching Space release out of the editor`() {
    var keys = DictationKeys()
    #expect(keys.handle(.keyDown, key: kVK_Space, flags: left) == .begin)
    #expect(keys.handle(.flagsChanged, key: kVK_Shift, flags: [left, .maskShift]) == nil)
    #expect(keys.handle(.flagsChanged, key: kVK_Option, flags: right) == .finish)
    #expect(keys.handle(.keyDown, key: kVK_Space, repeated: true) == .swallow)
    #expect(keys.handle(.keyUp, key: kVK_Space) == .swallow)
    #expect(keys.handle(.keyDown, key: kVK_Space) == nil)
}

@Test(arguments: [kVK_Space, kVK_Escape])
func `a tap interruption cancels the hold but retains the captured key until release`(key: Int) {
    var keys = DictationKeys()
    #expect(keys.handle(.keyDown, key: kVK_Space, flags: left) == .begin)
    if key == kVK_Escape {
        #expect(keys.handle(.keyDown, key: kVK_Escape, pending: true) == .cancel)
    }
    keys.interrupt()
    #expect(keys.handle(.flagsChanged, key: kVK_Option) == nil)
    #expect(keys.handle(.keyDown, key: key, repeated: true) == .swallow)
    #expect(keys.handle(.keyUp, key: key) == .swallow)
    #expect(keys.handle(.keyDown, key: key) == nil)
    #expect(keys.handle(.keyUp, key: key) == nil)
}

@Test func `a missed key up cannot steal a fresh Space or Escape from another app`() {
    var keys = DictationKeys()
    #expect(keys.handle(.keyDown, key: kVK_Space, flags: left) == .begin)
    #expect(keys.handle(.keyDown, key: kVK_Escape, pending: true) == .cancel)
    #expect(keys.handle(.keyDown, key: kVK_Space) == nil)
    #expect(keys.handle(.keyDown, key: kVK_Escape) == nil)
    #expect(keys.handle(.keyUp, key: kVK_Escape) == nil)
    #expect(keys.handle(.keyUp, key: kVK_Space) == nil)
    #expect(keys.handle(.keyDown, key: kVK_Space, flags: left) == .begin)
}

@Test func `a second shortcut while transcribing does not type into the pending destination`() {
    var keys = DictationKeys()
    #expect(keys.handle(.keyDown, key: kVK_Space, flags: left) == .begin)
    #expect(keys.handle(.keyUp, key: kVK_Space) == .finish)
    #expect(keys.handle(.keyDown, key: kVK_Space, flags: left, busy: true, pending: true) == .swallow)
    #expect(keys.handle(.keyUp, key: kVK_Space) == .swallow)
    #expect(keys.handle(.keyDown, key: kVK_Space) == nil)
}

@Test func `a fresh Space during a lost hold cancels recording and reaches the editor`() {
    var keys = DictationKeys()
    #expect(keys.handle(.keyDown, key: kVK_Space, flags: left) == .begin)
    #expect(keys.handle(.keyDown, key: kVK_Space, busy: true, pending: true) == .cancelAndPass)
    #expect(keys.handle(.keyUp, key: kVK_Space) == nil)
    #expect(keys.handle(.flagsChanged, key: kVK_Option) == nil)
}

@Test func `repeating the shortcut after a lost release cancels without typing into the editor`() {
    var keys = DictationKeys()
    #expect(keys.handle(.keyDown, key: kVK_Space, flags: left) == .begin)
    #expect(keys.handle(.keyDown, key: kVK_Space, flags: left, pending: true) == .cancel)
    #expect(keys.handle(.keyDown, key: kVK_Space, flags: left, repeated: true) == .swallow)
    #expect(keys.handle(.keyUp, key: kVK_Space) == .swallow)
    #expect(keys.handle(.keyDown, key: kVK_Space) == nil)
}

@Test(arguments: [true, false]) func `pressing Escape cancels a hold or its final without leaking key releases`(
    released: Bool,
) {
    var keys = DictationKeys()
    #expect(keys.handle(.keyDown, key: kVK_Space, flags: left) == .begin)
    if released {
        #expect(keys.handle(.keyUp, key: kVK_Space) == .finish)
    }
    #expect(keys.handle(.keyDown, key: kVK_Escape, pending: true) == .cancel)
    #expect(keys.handle(.keyDown, key: kVK_Escape, repeated: true) == .swallow)
    #expect(keys.handle(.keyUp, key: kVK_Escape) == .swallow)
    if !released {
        #expect(keys.handle(.keyUp, key: kVK_Space) == .swallow)
    }
    #expect(keys.handle(.keyDown, key: kVK_Escape) == nil)
}

@Test func `the preview clears the line and stays on the correct display`() {
    let main = CGRect(x: 0, y: 80, width: 1280, height: 850)
    let other = CGRect(x: -940, y: -600, width: 940, height: 720)
    for display in [main, other] {
        for x in [display.minX, display.midX, display.maxX - 2] {
            for y in [display.minY, display.midY, display.maxY - 19] {
                let line = CGRect(x: x, y: y, width: 0, height: 18)
                let caret = CGRect(x: x, y: 960 - line.maxY, width: 0, height: 18)
                let placement = DictationPlacement(caret: caret, height: 960, displays: [main, other], fallback: main)
                #expect(!placement.compact)
                #expect(display.contains(placement.frame))
                #expect(placement.frame.maxY < line.minY || placement.frame.minY > line.maxY)
                #expect(placement.frame.size == CGSize(width: 354, height: 44))
            }
        }
    }
}

@Test func `a verified editor without usable cursor geometry gets a compact meter above the Dock`() {
    let screen = CGRect(x: -940, y: -625, width: 940, height: 700)
    for rect in [nil, CGRect.zero, CGRect(x: 4000, y: 40, width: 1, height: 15)] {
        let result = DictationPlacement(caret: rect, height: 960, displays: [screen], fallback: screen)
        #expect(result.compact)
        #expect(result.frame.midX == screen.midX)
        #expect(result.frame.minY == screen.minY + 16)
    }
}

@Test func `an empty AppKit range can report the line above the actual caret`() {
    let screen = CGRect(x: 0, y: 0, width: 1512, height: 982)
    let empty = CGRect(x: 456, y: 287, width: 0, height: 18)
    let glyph = CGRect(x: 456, y: 305, width: 8, height: 18)
    for bounds in [empty, glyph] {
        let placement = DictationPlacement(caret: bounds, height: screen.height, displays: [screen], fallback: screen)
        #expect(!placement.compact)
        #expect(placement.frame.maxY == screen.height - glyph.maxY - 8)
    }
}
