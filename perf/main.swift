import EvKit
import Foundation

let args = CommandLine.arguments
let count = Int(args[1])!
let reps = Int(args[2])!
let mixed = args[3] == "mixed"
let decoder = JSONDecoder()
let ordinary = try decoder.decode(Event.self, from: Data(#"{"seq":0,"type":"unrelated"}"#.utf8))
let start = try decoder.decode(Event.self, from: Data(#"{"seq":0,"type":"delegation","delegation":{"action":"start","child":"00000000000000000000000000000001","call":"call","machine":"","status":"starting","task":"Task"}}"#.utf8))
let update = try decoder.decode(Event.self, from: Data(#"{"seq":0,"type":"delegation","delegation":{"action":"update","child":"00000000000000000000000000000001","status":"running"}}"#.utf8))
var total = 0
for _ in 0..<reps {
    var transcript = Transcript()
    let clock = ContinuousClock.now
    for i in 1...count {
        var event = mixed && i == 1 ? start : mixed && i % 1000 == 0 ? update : ordinary
        event.seq = UInt64(i)
        transcript.apply(event)
    }
    print("count=\(count) mode=\(args[3]) elapsed=\(ContinuousClock.now-clock) items=\(transcript.items.count)")
    total += transcript.items.count
}
print("checksum=\(total)")
