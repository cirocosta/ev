@testable import ev
import EvKit
import Foundation
import Testing

private func element(_ line: String) throws -> EvClient.StreamElement {
    try .event(JSONDecoder().decode(Event.self, from: Data(line.utf8)))
}

/// Every delta is folded, and the text is decoded only when it is read:
/// a 128 KiB answer in 8,192 deltas of 16 bytes, read once every 16 as a
/// frame would, decodes what those reads show, not the 512 MiB of every
/// prefix. Offsets and the answer's end work as before.
@MainActor
@Test
func streamedTextIsDecodedWhenItIsRead() throws {
    let client = try EvClient(endpoint: Endpoint(baseURL: #require(URL(string: "http://127.0.0.1:9")), token: ""))
    let model = SessionModel(client: client, id: "s", info: nil, submit: { _ in })
    model.receive(liveFrame())
    try model.receive(element(#"{"seq":1,"type":"turn.start","turn_start":{"id":"t1"}}"#))
    let chunk = "0123456789abcde\\n"
    var shown = 0
    for n in 0 ..< 8192 {
        try model.receive(element(#"{"type":"text","text":{"turn":"t1","offset":\#(n * 16),"delta":"\#(chunk)"}}"#))
        if n % 16 == 15 {
            #expect(model.streamedText.utf8.count == (n + 1) * 16)
            shown += (n + 1) * 16
        }
    }
    #expect(model.decodedBytes == shown)
    // read again with nothing new: decoded already.
    #expect(model.streamedText.utf8.count == 128 << 10)
    #expect(model.decodedBytes == shown)
    // a delta past the end is a gap: the text holds, and nothing is new.
    try model.receive(element(#"{"type":"text","text":{"turn":"t1","offset":999999,"delta":"x"}}"#))
    #expect(model.streamedText.utf8.count == 128 << 10)
    #expect(model.decodedBytes == shown)
    // the answer's record clears it, with its row, in one update.
    try model.receive(element(#"{"seq":2,"type":"message","message":{"role":"assistant","text":"done"}}"#))
    #expect(model.streamedText.isEmpty)
    #expect(model.lines.count == 1)
    #expect(model.lines.first?.answer?.text == "done")
}
