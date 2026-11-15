// Helper of scripts/parity-capture.sh: window lookup, resizing, image composing,
// burst capture and a short movie, with system frameworks only. The script
// compiles it into its scratch directory.
//
//   parity-tools windows PID      one line per window of PID: id width height
//   parity-tools size PNG         "width height" in pixels
//   parity-tools pair OLD NEW OUT OLD-LABEL NEW-LABEL
//   parity-tools movie OUT.mov FPS FRAME.png...
//   parity-tools resize PID WIDTH HEIGHT   set the size of PID's window, in points
//   parity-tools burst ID FPS SECONDS DIR  capture window ID at FPS into DIR/NNNN.png
//
// `windows` lists only on-screen, layer 0 windows of the process, widths
// and heights in points. Nothing here reads the screen: capturing is
// `screencapture -l ID`, by window id.

import AppKit
import AVFoundation
import CoreGraphics
import Foundation
import ApplicationServices
import ImageIO
import UniformTypeIdentifiers

func fail(_ message: String) -> Never {
    FileHandle.standardError.write(Data((message + "\n").utf8))
    exit(1)
}

func load(_ path: String) -> CGImage {
    let url = URL(fileURLWithPath: path) as CFURL
    guard let source = CGImageSourceCreateWithURL(url, nil),
        let image = CGImageSourceCreateImageAtIndex(source, 0, nil)
    else { fail("cannot read \(path)") }
    return image
}

func save(_ image: CGImage, _ path: String) {
    let url = URL(fileURLWithPath: path) as CFURL
    guard let out = CGImageDestinationCreateWithURL(url, UTType.png.identifier as CFString, 1, nil)
    else { fail("cannot write \(path)") }
    CGImageDestinationAddImage(out, image, nil)
    if !CGImageDestinationFinalize(out) { fail("cannot write \(path)") }
}

func context(_ width: Int, _ height: Int) -> CGContext {
    guard
        let cx = CGContext(
            data: nil, width: width, height: height, bitsPerComponent: 8, bytesPerRow: 0,
            space: CGColorSpace(name: CGColorSpace.sRGB)!,
            bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue)
    else { fail("no context") }
    return cx
}

func windows(_ pid: Int32) {
    let list =
        CGWindowListCopyWindowInfo([.optionOnScreenOnly], kCGNullWindowID) as? [[String: Any]] ?? []
    for window in list {
        guard (window[kCGWindowOwnerPID as String] as? Int32) == pid,
            (window[kCGWindowLayer as String] as? Int) == 0,
            let id = window[kCGWindowNumber as String] as? Int,
            let bounds = window[kCGWindowBounds as String] as? [String: Any],
            let w = bounds["Width"] as? Double, let h = bounds["Height"] as? Double
        else { continue }
        print(id, Int(w.rounded()), Int(h.rounded()))
    }
}

func drawLabel(_ cx: CGContext, _ text: String, x: CGFloat, y: CGFloat, size: CGFloat) {
    let attributes: [NSAttributedString.Key: Any] = [
        .font: NSFont.systemFont(ofSize: size, weight: .semibold),
        .foregroundColor: NSColor.white,
    ]
    let line = CTLineCreateWithAttributedString(NSAttributedString(string: text, attributes: attributes))
    cx.textPosition = CGPoint(x: x, y: y)
    CTLineDraw(line, cx)
}

func pair(_ old: String, _ new: String, _ out: String, _ oldLabel: String, _ newLabel: String) {
    let a = load(old)
    let b = load(new)
    let gap = 24
    let band = 56
    let width = a.width + gap + b.width
    let height = max(a.height, b.height) + band
    let cx = context(width, height)
    cx.setFillColor(CGColor(red: 0.12, green: 0.12, blue: 0.13, alpha: 1))
    cx.fill(CGRect(x: 0, y: 0, width: width, height: height))
    cx.draw(a, in: CGRect(x: 0, y: 0, width: a.width, height: a.height))
    cx.draw(b, in: CGRect(x: a.width + gap, y: 0, width: b.width, height: b.height))
    let top = CGFloat(height - band + 18)
    drawLabel(cx, oldLabel, x: 16, y: top, size: 26)
    drawLabel(cx, newLabel, x: CGFloat(a.width + gap + 16), y: top, size: 26)
    guard let image = cx.makeImage() else { fail("no image") }
    save(image, out)
}

func movie(_ out: String, _ fps: Int32, _ frames: [String]) {
    guard let first = frames.first else { fail("no frames") }
    let probe = load(first)
    // H.264 wants even sizes.
    let width = probe.width & ~1
    let height = probe.height & ~1
    try? FileManager.default.removeItem(atPath: out)
    guard let writer = try? AVAssetWriter(outputURL: URL(fileURLWithPath: out), fileType: .mov)
    else { fail("cannot write \(out)") }
    let input = AVAssetWriterInput(
        mediaType: .video,
        outputSettings: [
            AVVideoCodecKey: AVVideoCodecType.h264, AVVideoWidthKey: width,
            AVVideoHeightKey: height,
            AVVideoCompressionPropertiesKey: [AVVideoAverageBitRateKey: 3_000_000],
        ])
    let adaptor = AVAssetWriterInputPixelBufferAdaptor(
        assetWriterInput: input,
        sourcePixelBufferAttributes: [
            kCVPixelBufferPixelFormatTypeKey as String: kCVPixelFormatType_32BGRA,
            kCVPixelBufferWidthKey as String: width, kCVPixelBufferHeightKey as String: height,
        ])
    writer.add(input)
    writer.startWriting()
    writer.startSession(atSourceTime: .zero)
    for (n, path) in frames.enumerated() {
        let image = load(path)
        while !input.isReadyForMoreMediaData { usleep(2000) }
        var buffer: CVPixelBuffer?
        CVPixelBufferCreate(nil, width, height, kCVPixelFormatType_32BGRA, nil, &buffer)
        guard let buffer else { fail("no buffer") }
        CVPixelBufferLockBaseAddress(buffer, [])
        guard
            let cx = CGContext(
                data: CVPixelBufferGetBaseAddress(buffer), width: width, height: height,
                bitsPerComponent: 8, bytesPerRow: CVPixelBufferGetBytesPerRow(buffer),
                space: CGColorSpaceCreateDeviceRGB(),
                bitmapInfo: CGImageAlphaInfo.premultipliedFirst.rawValue
                    | CGBitmapInfo.byteOrder32Little.rawValue)
        else { fail("no context") }
        // fit, keeping the aspect: a resize changes the window's shape
        let scale = min(Double(width) / Double(image.width), Double(height) / Double(image.height))
        let w = Double(image.width) * scale
        let h = Double(image.height) * scale
        cx.setFillColor(CGColor(red: 0, green: 0, blue: 0, alpha: 1))
        cx.fill(CGRect(x: 0, y: 0, width: width, height: height))
        cx.draw(
            image,
            in: CGRect(x: (Double(width) - w) / 2, y: (Double(height) - h) / 2, width: w, height: h))
        CVPixelBufferUnlockBaseAddress(buffer, [])
        adaptor.append(buffer, withPresentationTime: CMTime(value: Int64(n), timescale: fps))
    }
    input.markAsFinished()
    let done = DispatchSemaphore(value: 0)
    writer.finishWriting { done.signal() }
    done.wait()
    if writer.status != .completed { fail("movie failed: \(String(describing: writer.error))") }
}

// resizes through the accessibility API; the caller must be trusted.
func resize(_ pid: Int32, _ width: Double, _ height: Double) {
    let app = AXUIElementCreateApplication(pid)
    var value: CFTypeRef?
    guard AXUIElementCopyAttributeValue(app, kAXWindowsAttribute as CFString, &value) == .success,
        let windows = value as? [AXUIElement], let window = windows.first
    else { fail("no accessible window for \(pid): is the terminal trusted for accessibility?") }
    var size = CGSize(width: width, height: height)
    guard let wrapped = AXValueCreate(.cgSize, &size) else { fail("no size value") }
    let status = AXUIElementSetAttributeValue(window, kAXSizeAttribute as CFString, wrapped)
    if status != .success { fail("cannot resize: \(status.rawValue)") }
}

// starts one screencapture per frame at a steady cadence, so that the
// capture time of one frame does not set the rate; prints the achieved
// frames per second, from the start times of the captures.
func burst(_ id: String, _ fps: Double, _ seconds: Double, _ directory: String) {
    try? FileManager.default.createDirectory(atPath: directory, withIntermediateDirectories: true)
    let count = Int(fps * seconds)
    let start = Date()
    var children: [Process] = []
    var started: [Double] = []
    for n in 0..<count {
        let wait = Double(n) / fps - Date().timeIntervalSince(start)
        if wait > 0 { Thread.sleep(forTimeInterval: wait) }
        let child = Process()
        child.executableURL = URL(fileURLWithPath: "/usr/sbin/screencapture")
        child.arguments = ["-l", id, "-o", "-x", String(format: "%@/%04d.png", directory, n)]
        try? child.run()
        children.append(child)
        started.append(Date().timeIntervalSince(start))
    }
    for child in children { child.waitUntilExit() }
    let span = (started.last ?? 1) - (started.first ?? 0)
    print(String(format: "%.2f", Double(max(count - 1, 1)) / max(span, 0.001)))
}

let args = CommandLine.arguments
switch args.count > 1 ? args[1] : "" {
case "windows" where args.count == 3:
    windows(Int32(args[2]) ?? 0)
case "size" where args.count == 3:
    let image = load(args[2])
    print(image.width, image.height)
case "pair" where args.count == 7:
    pair(args[2], args[3], args[4], args[5], args[6])
case "movie" where args.count >= 5:
    movie(args[2], Int32(args[3]) ?? 10, Array(args[4...]))
case "resize" where args.count == 5:
    resize(Int32(args[2]) ?? 0, Double(args[3]) ?? 0, Double(args[4]) ?? 0)
case "burst" where args.count == 6:
    burst(args[2], Double(args[3]) ?? 10, Double(args[4]) ?? 1, args[5])
default:
    fail("usage: parity-tools windows PID | size PNG | pair OLD NEW OUT OLDLABEL NEWLABEL | movie OUT FPS FRAME... | resize PID W H | burst ID FPS SECONDS DIR")
}
