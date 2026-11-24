import Foundation

/// RFC 3339 times as the server writes them, with up to nanosecond
/// fractions and a numeric offset.
public enum EvTime {
    public static func parse(_ s: String) -> Date? {
        let fractional = Date.ISO8601FormatStyle(includingFractionalSeconds: true)
        if let d = try? fractional.parse(s) {
            return d
        }
        return try? Date.ISO8601FormatStyle().parse(s)
    }
}
