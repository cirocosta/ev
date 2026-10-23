import Foundation
import AVFoundation

// permission must be granted explicitly outside this helper.
guard AVCaptureDevice.authorizationStatus(for: .audio) == .authorized else {
    FileHandle.standardError.write(Data("microphone needs permission in System Settings; restart ev and try again".utf8))
    exit(1)
}
let engine = AVAudioEngine()
let input = engine.inputNode
let source = input.outputFormat(forBus: 0)
guard let target = AVAudioFormat(commonFormat: .pcmFormatInt16, sampleRate: 24000, channels: 1, interleaved: true),
      let converter = AVAudioConverter(from: source, to: target) else { exit(2) }
let output = FileHandle.standardOutput
let gate = NSLock()
input.installTap(onBus: 0, bufferSize: 1024, format: source) { buffer, _ in
    gate.lock(); defer { gate.unlock() }
    let count = AVAudioFrameCount(ceil(Double(buffer.frameLength) * 24000 / source.sampleRate) + 8)
    guard let pcm = AVAudioPCMBuffer(pcmFormat: target, frameCapacity: count) else { return }
    var supplied = false
    var error: NSError?
    let result = converter.convert(to: pcm, error: &error) { _, status in
        if supplied { status.pointee = .noDataNow; return nil }
        supplied = true; status.pointee = .haveData; return buffer
    }
    if error != nil || result == .error { exit(3) }
    if let pointer = pcm.int16ChannelData, pcm.frameLength > 0 {
        output.write(Data(bytes: pointer[0], count: Int(pcm.frameLength) * 2))
    }
}
do { try engine.start() } catch {
    FileHandle.standardError.write(Data("microphone capture failed; check System Settings and try again".utf8)); exit(4)
}
RunLoop.main.run()
