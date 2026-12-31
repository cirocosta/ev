import AVFoundation
import EvKit

/// Keeps just the incomplete packet between tap callbacks. Complete
/// packets copy out of the converter's buffer directly.
public struct Packetizer {
    public init() {}

    private static let size = LiveRoom.samples * MemoryLayout<Int16>.stride
    private var partial = Data(count: size)
    private var held = 0

    public mutating func reset() {
        held = 0
    }

    @discardableResult
    public mutating func append(_ samples: UnsafeBufferPointer<Int16>, emit: (Data) -> Void) -> Int {
        let bytes = UnsafeRawBufferPointer(samples)
        guard let start = bytes.baseAddress, !bytes.isEmpty else { return 0 }
        var offset = 0
        var count = 0
        if held > 0 {
            offset = min(Self.size - held, bytes.count)
            hold(UnsafeRawBufferPointer(rebasing: bytes.prefix(offset)))
            guard held == Self.size else { return 0 }
            emit(partial.withUnsafeBytes { Data($0) })
            held = 0
            count = 1
        }
        while bytes.count - offset >= Self.size {
            emit(Data(bytes: start + offset, count: Self.size))
            offset += Self.size
            count += 1
        }
        if offset < bytes.count {
            hold(UnsafeRawBufferPointer(rebasing: bytes.suffix(from: offset)))
        }
        return count
    }

    private mutating func hold(_ bytes: UnsafeRawBufferPointer) {
        let space = held ..< (held + bytes.count)
        partial.withUnsafeMutableBytes { (buffer: UnsafeMutableRawBufferPointer) in
            UnsafeMutableRawBufferPointer(rebasing: buffer[space]).copyBytes(from: bytes)
        }
        held += bytes.count
    }
}

/// The converted sound of one tap callback: one buffer, made with the
/// tap and used again by every callback after, so steady-state capture
/// does not allocate a PCM buffer per callback (each packet's Data still
/// does). It grows only if a callback is larger than any before. Only the
/// tap's thread touches it.
public final class CaptureScratch: @unchecked Sendable {
    public let format: AVAudioFormat
    private var reused: AVAudioPCMBuffer?

    public init(format: AVAudioFormat, frames: AVAudioFrameCount = 0) {
        self.format = format
        if frames > 0 {
            reused = AVAudioPCMBuffer(pcmFormat: format, frameCapacity: frames)
        }
    }

    /// The output frames a callback of `frames` input frames can need,
    /// with headroom for the converter's resampling state.
    public static func frames(
        for frames: AVAudioFrameCount, from input: AVAudioFormat, to wire: AVAudioFormat
    ) -> AVAudioFrameCount {
        AVAudioFrameCount(Double(frames) * wire.sampleRate / input.sampleRate) + 32
    }

    public func buffer(holding frames: AVAudioFrameCount) -> AVAudioPCMBuffer? {
        if let reused, reused.frameCapacity >= frames {
            reused.frameLength = 0
            return reused
        }
        reused = AVAudioPCMBuffer(pcmFormat: format, frameCapacity: frames)
        return reused
    }
}
