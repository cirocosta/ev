import Foundation
import AVFoundation
import CoreAudio

func captureConverter(from source: AVAudioFormat, room: Bool) -> AVAudioConverter {
    guard let pcm = AVAudioFormat(commonFormat: .pcmFormatInt16, sampleRate: 24000, channels: 1, interleaved: true),
          let converter = AVAudioConverter(from: source, to: pcm) else { exit(2) }
    // macOS voice processing can expose the processed mic on several
    // discrete channels. automatic mixing can map mono to silence (-1).
    if room && source.channelCount > 1 {
        converter.channelMap = [0]
    }
    return converter
}

#if EV_TEST_CAPTURE
// exercise the voice processing layout without opening any audio devices.
let layout = AVAudioChannelLayout(layoutTag: kAudioChannelLayoutTag_DiscreteInOrder | 7)!
let source = AVAudioFormat(standardFormatWithSampleRate: 48000, channelLayout: layout)
let converter = captureConverter(from: source, room: true)
let input = AVAudioPCMBuffer(pcmFormat: source, frameCapacity: 4800)!
input.frameLength = input.frameCapacity
for channel in 0 ..< 7 {
    input.floatChannelData![channel].update(repeating: channel == 0 ? 0.25 : 0, count: 4800)
}
let output = AVAudioPCMBuffer(pcmFormat: converter.outputFormat, frameCapacity: 2400)!
var supplied = false
let status = converter.convert(to: output, error: nil) { _, status in
    if supplied { status.pointee = .noDataNow; return nil }
    supplied = true
    status.pointee = .haveData
    return input
}
guard status != .error, output.frameLength > 500, output.int16ChannelData![0][500] > 8000 else { exit(1) }
#else
// all callback buffers are bounded; pipe writes happen on the capture worker.
final class AudioState {
    let gate=NSLock()
    var playback=[[Int16]]();var current=[Int16]();var offset=0
    var capture=[Data]();var partial=Data();var captureWriting=false
    var muted=false;var generation:UInt64=0
    let output=FileHandle.standardOutput
    let captureQueue=DispatchQueue(label:"ev.voice.capture")
    func fail(_ text:String)->Never {FileHandle.standardError.write(Data(text.utf8));exit(1)}
    func captureGeneration() -> UInt64? {
        gate.lock()
        defer { gate.unlock() }
        return muted ? nil : generation
    }
    func captured(_ bytes: Data, generation capturedGeneration: UInt64, began: UInt64) {
        gate.lock()
        if muted || generation != capturedGeneration {gate.unlock();return}
        var samples = (960 - partial.count) / 2
        partial.append(bytes)
        while partial.count >= 960 {
            var epoch=generation.littleEndian
            var packet=withUnsafeBytes(of:&epoch){Data($0)}
            // stamp the last sample, including when a hardware buffer yields several packets.
            var capturedAt = (began + UInt64(samples) * 1_000_000_000 / 24_000).littleEndian
            withUnsafeBytes(of: &capturedAt) { packet.append(contentsOf: $0) }
            packet.append(partial.prefix(960))
            partial.removeFirst(960)
            samples += 480
            if capture.count>=8 {capture.removeFirst()}
            capture.append(packet)
        }
        let start = !captureWriting && !capture.isEmpty
        if start {captureWriting=true}
        gate.unlock()
        if start {captureQueue.async {self.drain()}}
    }
    func drain(){while true{gate.lock();if capture.isEmpty{captureWriting=false;gate.unlock();return};let next=capture.removeFirst();gate.unlock();output.write(next)}}
    func render(_ data:UnsafeMutableAudioBufferListPointer,_ frames:Int){
        for buffer in data {if let pointer=buffer.mData{memset(pointer,0,Int(buffer.mDataByteSize))}}
        guard gate.try() else{return};defer{gate.unlock()}
        for index in 0..<frames {
            if offset>=current.count {if playback.isEmpty {return};current=playback.removeFirst();offset=0}
            let value=Float(current[offset])/32768;offset+=1
            for buffer in data {buffer.mData?.assumingMemoryBound(to:Float.self)[index]=value}
        }
    }
    func accept(_ kind:UInt8,_ payload:Data)throws{
        gate.lock();defer{gate.unlock()}
        if kind==1 {
            guard payload.count==960 else{throw NSError(domain:"audio format",code:1)}
            let samples=stride(from:0,to:payload.count,by:2).map{Int16(bitPattern:UInt16(payload[$0])|UInt16(payload[$0+1])<<8)}
            if playback.count>=12{playback.removeFirst()};playback.append(samples)
        }else if kind==2{playback.removeAll(keepingCapacity:true);current.removeAll(keepingCapacity:true);offset=0}
        else if kind==3{guard payload.count==9 else{throw NSError(domain:"mute format",code:1)};generation=payload.prefix(8).enumerated().reduce(0){$0|UInt64($1.element)<<($1.offset*8)};muted=payload[8] != 0;partial.removeAll(keepingCapacity:true);capture.removeAll(keepingCapacity:true)}
        else{throw NSError(domain:"audio command",code:1)}
    }
}
// the devices and formats a room joined with: hardware formats on both
// sides and the format capture converts from. AVAudioEngine with voice
// processing stays on the devices it started with, so a new system default
// is a route change even when the engine posts nothing.
struct Route: Equatable {
    var input: AudioDeviceID, output: AudioDeviceID
    var microphone: [Double], speaker: [Double], capture: [Double]
    static func now() -> Route {
        Route(input: device(kAudioHardwarePropertyDefaultInputDevice), output: device(kAudioHardwarePropertyDefaultOutputDevice),
              microphone: shape(engine.inputNode.inputFormat(forBus: 0)), speaker: shape(engine.outputNode.outputFormat(forBus: 0)),
              capture: shape(engine.inputNode.outputFormat(forBus: 0)))
    }
    var known: Bool { input != 0 && output != 0 && ![microphone, speaker, capture].joined().contains(0) }
    static func device(_ selector: AudioObjectPropertySelector) -> AudioDeviceID {
        var address = AudioObjectPropertyAddress(mSelector: selector, mScope: kAudioObjectPropertyScopeGlobal, mElement: kAudioObjectPropertyElementMain)
        var device = AudioDeviceID(0)
        var size = UInt32(MemoryLayout<AudioDeviceID>.size)
        return AudioObjectGetPropertyData(AudioObjectID(kAudioObjectSystemObject), &address, 0, nil, &size, &device) == noErr ? device : 0
    }
    static func shape(_ format: AVAudioFormat) -> [Double] { [format.sampleRate, Double(format.channelCount)] }
}
func exact(_ count:Int)->Data?{var bytes=Data();while bytes.count<count{let part=FileHandle.standardInput.readData(ofLength:count-bytes.count);if part.isEmpty{return nil};bytes.append(part)};return bytes}
guard AVCaptureDevice.authorizationStatus(for:.audio) == .authorized else {FileHandle.standardError.write(Data("microphone permission is required in System Settings".utf8));exit(1)}
let room = CommandLine.arguments.contains("--room")
let state = AudioState()
state.muted = room
let engine = AVAudioEngine()
guard let format=AVAudioFormat(commonFormat:.pcmFormatFloat32,sampleRate:24000,channels:1,interleaved:false) else{exit(2)}
let output=AVAudioSourceNode(format:format){_,_,count,buffers in state.render(UnsafeMutableAudioBufferListPointer(buffers),Int(count));return noErr}
// voice processing runs input and output through one I/O unit, which
// takes its output format from the graph as it is when processing is
// enabled. connect the speaker path first or start fails with -10875.
engine.attach(output);engine.connect(output,to:engine.mainMixerNode,format:format)
let input = engine.inputNode
if room {
    do { try input.setVoiceProcessingEnabled(true) }
    catch { state.fail("voice processing is unavailable for these audio devices") }
}
// installs the capture tap for the input node's current format. a room
// reinstalls it when voice processing reconfigures the same devices.
@Sendable @discardableResult func installCapture() -> [Double] {
    let source = input.outputFormat(forBus: 0)
    guard source.sampleRate > 0, source.channelCount > 0 else { state.fail("no microphone available") }
    let converter = captureConverter(from: source, room: room)
    var convertedGeneration: UInt64?
    var scratch: AVAudioPCMBuffer?
    input.installTap(onBus:0,bufferSize:1024,format:source){buffer,when in
        guard let generation = state.captureGeneration() else { return }
        guard !room || when.isHostTimeValid else { return }
        let began = room ? UInt64(AVAudioTime.seconds(forHostTime: when.hostTime) * 1_000_000_000) : 0
        if convertedGeneration != generation {
            converter.reset()
            convertedGeneration = generation
            // the first hardware buffer can straddle the unmute command.
            if room { return }
        }
        let capacity = AVAudioFrameCount(ceil(Double(buffer.frameLength) * 24000 / source.sampleRate) + 8)
        if capacity > scratch?.frameCapacity ?? 0 {
            scratch = AVAudioPCMBuffer(pcmFormat: converter.outputFormat, frameCapacity: capacity)
        }
        guard let converted = scratch else { return }
        var supplied=false;var error:NSError?
        let status=converter.convert(to:converted,error:&error){_,status in if supplied{status.pointee = .noDataNow;return nil};supplied=true;status.pointee = .haveData;return buffer}
        if error != nil || status == .error{state.fail("voice microphone conversion failed")}
        if let pointer=converted.int16ChannelData,converted.frameLength>0{state.captured(Data(bytes:pointer[0],count:Int(converted.frameLength)*2), generation: generation, began: began)}
    }
    return Route.shape(source)
}
var tapped = installCapture()
// a room joins one hardware route; a new route needs another explicit join.
// take the route once the duplex graph is configured and watch it from
// before start, so a change during startup is caught, and send Ready only
// after the started graph is checked against it. route work is serial.
let routeQueue = DispatchQueue(label: "ev.voice.route")
// the route now, with capture as the installed tap converts it.
@Sendable func golden() -> Route { var route = Route.now(); route.capture = tapped; return route }
var joined = golden()
var started = false
var rebuilds = 0
func checkRoute() {
    guard started else { return }
    let now = Route.now()
    guard now.known, now.input == joined.input, now.output == joined.output else { state.fail("Live Voice audio route changed") }
    // voice processing posts a configuration change just after start while
    // the engine keeps running on the same route; that needs nothing.
    if engine.isRunning && now == joined { return }
    // on the same devices it can also settle on another channel count just
    // after start, which stops the engine or leaves the tap on the old
    // format, mostly when the previous voice processing client has just
    // closed. rebuild capture for the new format; no audio is captured
    // while the tap is off.
    rebuilds += 1
    guard rebuilds <= 3 else { state.fail("Live Voice audio route changed") }
    engine.stop()
    input.removeTap(onBus: 0)
    tapped = installCapture()
    do { try engine.start() } catch { state.fail("voice audio devices failed; check System Settings") }
    joined = golden()
    guard joined.known, joined.input == now.input, joined.output == now.output else { state.fail("Live Voice audio route changed") }
}
if room {
    guard joined.known else { state.fail("Live Voice could not identify its microphone and speakers") }
    _ = NotificationCenter.default.addObserver(forName: .AVAudioEngineConfigurationChange, object: engine, queue: nil) { _ in routeQueue.async { checkRoute() } }
    for selector in [kAudioHardwarePropertyDefaultInputDevice, kAudioHardwarePropertyDefaultOutputDevice] {
        var address = AudioObjectPropertyAddress(mSelector: selector, mScope: kAudioObjectPropertyScopeGlobal, mElement: kAudioObjectPropertyElementMain)
        // the engine posts nothing when a default device moves, so without
        // these listeners a new route would go unnoticed; never join blind.
        let status = AudioObjectAddPropertyListenerBlock(AudioObjectID(kAudioObjectSystemObject), &address, routeQueue) { _, _ in checkRoute() }
        guard status == noErr else { state.fail("Live Voice could not watch its microphone and speakers") }
    }
}
do{try engine.start()}catch{state.fail("voice audio devices failed; check System Settings")}
if room {
    routeQueue.sync {
        started = true
        checkRoute()
        FileHandle.standardOutput.write(Data([1]))
    }
}
DispatchQueue.global().async{
    while let header=exact(5){let count=header[1...4].enumerated().reduce(0){$0|Int($1.element)<<($1.offset*8)};guard count<=960,let payload=exact(count)else{exit(1)};do{try state.accept(header[0],payload)}catch{exit(1)}}
    engine.stop();exit(0)
}
RunLoop.main.run()
#endif
