import Foundation

extension URLSession.AsyncBytes {
    var ndjsonRecords: NDJSONRecords {
        NDJSONRecords(bytes: self)
    }
}

/// Frame the wire bytes on LF. Unicode line separators inside JSON strings
/// are ordinary data, but AsyncBytes.lines splits on them.
struct NDJSONRecords: AsyncSequence {
    let bytes: URLSession.AsyncBytes

    func makeAsyncIterator() -> Iterator {
        Iterator(bytes: bytes.makeAsyncIterator())
    }

    struct Iterator: AsyncIteratorProtocol {
        private var bytes: URLSession.AsyncBytes.Iterator
        private var record: [UInt8] = []

        init(bytes: URLSession.AsyncBytes.Iterator) {
            self.bytes = bytes
        }

        mutating func next() async throws -> Data? {
            while let byte = try await bytes.next() {
                if byte == 0x0A {
                    if record.last == 0x0D {
                        record.removeLast()
                    }
                    if let data = takeRecord() {
                        return data
                    }
                    continue
                }
                record.append(byte)
            }
            // accept a final complete JSON record even if the sender
            // closed before its LF. the decoder still rejects a torn one.
            return takeRecord()
        }

        private mutating func takeRecord() -> Data? {
            guard !record.isEmpty else { return nil }
            let data = Data(record)
            // keep the small buffer warm without pinning the largest
            // replay record for the rest of a long-lived connection.
            record.removeAll(keepingCapacity: record.capacity <= 16 * 1024)
            return data
        }
    }
}
