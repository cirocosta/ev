/// Lowercase hexadecimal for identifiers and digest-based filenames.
public enum Hex {
    private static let digits = Array("0123456789abcdef".utf8)

    public static func encode(_ bytes: UnsafeRawBufferPointer) -> String {
        String(unsafeUninitializedCapacity: 2 * bytes.count) { output in
            var offset = 0
            for byte in bytes {
                output[offset] = digits[Int(byte >> 4)]
                output[offset + 1] = digits[Int(byte & 0x0F)]
                offset += 2
            }
            return offset
        }
    }
}
