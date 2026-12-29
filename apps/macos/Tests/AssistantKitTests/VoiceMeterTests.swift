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
    // The tap can arrive seconds after the first draw if another test
    // owns the main actor. Measure the decay from the wake.
    let resumed = CACurrentMediaTime()
    meter.draw(at: resumed + 1)
    meter.draw(at: resumed + 2)
    #expect(link.isPaused)
    meter.configure(display: .output, reduce: reduce)
    meter.draw(at: resumed + 3)
    meter.draw(at: resumed + 4)
    #expect(!link.isPaused)
}

@MainActor @Test
func `the first frame after a long gap clears the last spoken word`() throws {
    let meter = VoiceMeter.Meter(frame: NSRect(x: 0, y: 0, width: 100, height: 24))
    meter.input = .init()
    let window = NSWindow(contentRect: meter.frame, styleMask: .borderless, backing: .buffered, defer: false)
    window.contentView = meter
    defer { window.contentView = nil }
    meter.configure(display: .input, reduce: false)
    let trace = try #require(meter.layer?.sublayers?.compactMap { $0 as? CAShapeLayer }.first)
    let resting = try #require(trace.path)
    meter.input.feed(0.18)
    let now = CACurrentMediaTime()
    meter.draw(at: now + 0.01)
    meter.draw(at: now + 0.56)
    try #require(trace.path != resting)
    // AppKit suspends the display link when the window is occluded.
    meter.draw(at: now + 2)
    #expect(trace.path == resting)
    #expect(meter.link?.isPaused == true)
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

@MainActor @Test(arguments: [true, false])
func `an outgoing meter cannot steal the incoming meter's wake`(mute: Bool) async throws {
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
    if mute {
        input.feed(InputLevel.quiet)
        old.configure(display: .paused, reduce: false)
    } else {
        old.removeFromSuperview()
        input.feed(InputLevel.quiet)
    }
    // Both views share one wake. Wait for its delivery before checking the old view.
    try await waitForAudio { next.link?.isPaused == false }
    #expect(mute ? old.link?.isPaused == true : old.link == nil)
}
