import Foundation
import AVFoundation

// callback admission is bounded; the audio callback never waits for the pipe.
final class CaptureOutput {
    let gate=NSLock()
    let writer=DispatchQueue(label:"ev.dictation.output")
    var pending=[Data]()
    var queued=0
    var writing=false
    func publish(_ data:Data){
        gate.lock()
        if queued+data.count>512*960{gate.unlock();FileHandle.standardError.write(Data("microphone capture queue overflow".utf8));exit(3)}
        pending.append(data);queued+=data.count
        let start = !writing
        if start{writing=true}
        gate.unlock()
        if start{writer.async{self.drain()}}
    }
    func drain(){while true{gate.lock();if pending.isEmpty{writing=false;gate.unlock();return};let next=pending.removeFirst();queued-=next.count;gate.unlock();FileHandle.standardOutput.write(next)}}
    func finish(){writer.sync{self.drain()}}
}
guard AVCaptureDevice.authorizationStatus(for:.audio) == .authorized else{
    FileHandle.standardError.write(Data("microphone needs permission in System Settings; restart ev and try again".utf8));exit(1)
}
let engine=AVAudioEngine();let input=engine.inputNode;let source=input.outputFormat(forBus:0)
guard let target=AVAudioFormat(commonFormat:.pcmFormatInt16,sampleRate:24000,channels:1,interleaved:true),let converter=AVAudioConverter(from:source,to:target)else{exit(2)}
let output=CaptureOutput()
input.installTap(onBus:0,bufferSize:1024,format:source){buffer,_ in
    let count=AVAudioFrameCount(ceil(Double(buffer.frameLength)*24000/source.sampleRate)+8)
    guard let pcm=AVAudioPCMBuffer(pcmFormat:target,frameCapacity:count)else{return}
    var supplied=false;var error:NSError?
    let status=converter.convert(to:pcm,error:&error){_,status in if supplied{status.pointee = .noDataNow;return nil};supplied=true;status.pointee = .haveData;return buffer}
    if error != nil || status == .error{exit(3)}
    if let pointer=pcm.int16ChannelData,pcm.frameLength>0{output.publish(Data(bytes:pointer[0],count:Int(pcm.frameLength)*2))}
}
do{try engine.start()}catch{FileHandle.standardError.write(Data("microphone capture failed; check System Settings and try again".utf8));exit(4)}
DispatchQueue.global().async{
    // EOF cancels this short-lived helper; finish drains accepted callback data.
    let command=readLine();engine.stop();input.removeTap(onBus:0)
    if command=="finish"{output.finish()}
    exit(0)
}
RunLoop.main.run()
