import AppKit
@testable import EvAssistant
import Testing

@Test(arguments: [false, true]) @MainActor
func `a quiet microphone stops the clock until the first sound`(reduce: Bool) async throws {
    let meter = VoiceMeter.Meter(frame: NSRect(x: 0, y: 0, width: 100, height: 24))
    meter.input = .init()
    let window = NSWindow(contentRect: meter.frame, styleMask: .borderless, backing: .buffered, defer: false)
    window.contentView = meter
    defer { window.contentView = nil }
    meter.configure(display: .input, reduce: reduce)
    let link = try #require(meter.link)
    let now = CACurrentMediaTime()
    meter.draw(at: now + 0.5)
    #expect(!link.isPaused)
    meter.draw(at: now + 1)
    try #require(link.isPaused)
    let input = meter.input
    await Task.detached { input.feed(0.007) }.value
    #expect(link.isPaused)
    await Task.detached { input.feed(0.5) }.value
    try await waitForAudio { !link.isPaused }
    meter.draw(at: now + 3)
    meter.draw(at: now + 4)
    #expect(link.isPaused)
    input.feed(0.7)
    meter.configure(display: .paused, reduce: reduce)
    await Task.yield()
    #expect(link.isPaused)
    meter.configure(display: .output, reduce: reduce)
    meter.draw(at: now + 6)
    meter.draw(at: now + 7)
    #expect(!link.isPaused)
    meter.configure(display: .input, reduce: reduce)
    meter.draw(at: now + 10)
    meter.draw(at: now + 11)
    #expect(link.isPaused)
    window.contentView = nil
    input.feed(0.7)
    await Task.yield()
    #expect(meter.link == nil)
}

@MainActor @Test
func `a tap racing the last display sample keeps the clock running`() throws {
    let meter = VoiceMeter.Meter(frame: NSRect(x: 0, y: 0, width: 100, height: 24))
    let input = InputLevel()
    meter.input = input
    let window = NSWindow(contentRect: meter.frame, styleMask: .borderless, backing: .buffered, defer: false)
    window.contentView = meter
    defer { window.contentView = nil }
    meter.configure(display: .input, reduce: false)
    let link = try #require(meter.link)
    let lastSample = CACurrentMediaTime()
    input.feed(0.5)
    input.pause(meter, at: lastSample)
    #expect(!link.isPaused)
}

@MainActor @Test
func `an outgoing meter cannot steal the incoming meter's wake`() async throws {
    let frame = NSRect(x: 0, y: 0, width: 100, height: 24)
    let window = NSWindow(contentRect: frame, styleMask: .borderless, backing: .buffered, defer: false)
    let input = InputLevel()
    let old = VoiceMeter.Meter(frame: frame)
    let next = VoiceMeter.Meter(frame: frame)
    defer { window.contentView = nil }
    for meter in [old, next] {
        meter.input = input
        window.contentView?.addSubview(meter)
        meter.configure(display: .input, reduce: false)
        meter.draw(at: CACurrentMediaTime() + 1)
        try #require(meter.link?.isPaused == true)
    }
    old.removeFromSuperview()
    input.feed(InputLevel.quiet)
    try await waitForAudio { next.link?.isPaused == false }
    #expect(old.link == nil)
}
