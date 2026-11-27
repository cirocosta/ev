import Foundation
import AVFoundation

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
func exact(_ count:Int)->Data?{var bytes=Data();while bytes.count<count{let part=FileHandle.standardInput.readData(ofLength:count-bytes.count);if part.isEmpty{return nil};bytes.append(part)};return bytes}
guard AVCaptureDevice.authorizationStatus(for:.audio) == .authorized else {FileHandle.standardError.write(Data("microphone permission is required in System Settings".utf8));exit(1)}
let room = CommandLine.arguments.contains("--room")
let state = AudioState()
state.muted = room
let engine = AVAudioEngine()
let input = engine.inputNode
if room {
    do { try input.setVoiceProcessingEnabled(true) }
    catch { state.fail("voice processing is unavailable for these audio devices") }
}
let source = input.outputFormat(forBus: 0)
guard source.sampleRate > 0, source.channelCount > 0 else { state.fail("no microphone available") }
guard let pcm=AVAudioFormat(commonFormat:.pcmFormatInt16,sampleRate:24000,channels:1,interleaved:true),let converter=AVAudioConverter(from:source,to:pcm),let format=AVAudioFormat(commonFormat:.pcmFormatFloat32,sampleRate:24000,channels:1,interleaved:false) else{exit(2)}
let output=AVAudioSourceNode(format:format){_,_,count,buffers in state.render(UnsafeMutableAudioBufferListPointer(buffers),Int(count));return noErr}
engine.attach(output);engine.connect(output,to:engine.mainMixerNode,format:format)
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
        scratch = AVAudioPCMBuffer(pcmFormat: pcm, frameCapacity: capacity)
    }
    guard let converted = scratch else { return }
    var supplied=false;var error:NSError?
    let status=converter.convert(to:converted,error:&error){_,status in if supplied{status.pointee = .noDataNow;return nil};supplied=true;status.pointee = .haveData;return buffer}
    if error != nil || status == .error{state.fail("voice microphone conversion failed")}
    if let pointer=converted.int16ChannelData,converted.frameLength>0{state.captured(Data(bytes:pointer[0],count:Int(converted.frameLength)*2), generation: generation, began: began)}
}
do{try engine.start()}catch{state.fail("voice audio devices failed; check System Settings")}
if room {
    // a new hardware route needs another explicit room join.
    _ = NotificationCenter.default.addObserver(forName: .AVAudioEngineConfigurationChange, object: engine, queue: nil) { _ in
        state.fail("Live Voice audio route changed")
    }
    FileHandle.standardOutput.write(Data([1]))
}
DispatchQueue.global().async{
    while let header=exact(5){let count=header[1...4].enumerated().reduce(0){$0|Int($1.element)<<($1.offset*8)};guard count<=960,let payload=exact(count)else{exit(1)};do{try state.accept(header[0],payload)}catch{exit(1)}}
    engine.stop();exit(0)
}
RunLoop.main.run()
