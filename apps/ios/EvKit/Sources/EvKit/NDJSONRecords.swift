import Foundation

extension URLSession.AsyncBytes {
    var ndjsonRecords: NDJSONRecords { NDJSONRecords(bytes: self) }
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
            record.removeAll(keepingCapacity: true)
            while let byte = try await bytes.next() {
                if byte == 0x0A {
                    if record.last == 0x0D {
                        record.removeLast()
                    }
                    if !record.isEmpty {
                        return Data(record)
                    }
                    continue
                }
                record.append(byte)
            }
            return record.isEmpty ? nil : Data(record)
        }
    }
}
