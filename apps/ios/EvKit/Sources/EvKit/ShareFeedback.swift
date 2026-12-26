/// The share sheet reports only counts and stages, never provider or file details.
public enum ShareFeedback: Sendable {
    case inboxUnavailable
    case stagingFailed
    case publishFailed
    case completed(saved: Int, omissions: [ShareInbox.Staging.Omission])

    public var message: String {
        switch self {
        case .inboxUnavailable:
            return "ev’s shared inbox is unavailable. Keep the pictures and try again later."
        case .stagingFailed:
            return "ev could not prepare space for this share. Check available storage and try again."
        case .publishFailed:
            return "ev could not finish saving this share to the inbox. Try sharing again."
        case let .completed(saved, omissions):
            guard saved > 0 || !omissions.isEmpty else {
                return "ev found no supported pictures. Select a picture and share again."
            }
            var parts: [String] = []
            if saved > 0 {
                let pictures = saved == 1 ? "the picture" : "\(saved) pictures"
                parts.append("Saved \(pictures) to ev. Open ev to review and start a session.")
            }
            if !omissions.isEmpty {
                let left = omissions.count == 1 ? "1 picture was" : "\(omissions.count) pictures were"
                let reasons = ShareInbox.Staging.Omission.allCases.filter(omissions.contains).map(\.guidance)
                parts.append("\(left) left out: \(reasons.joined(separator: "; ")).")
            }
            return parts.joined(separator: "\n\n")
        }
    }
}

private extension ShareInbox.Staging.Omission {
    var guidance: String {
        switch self {
        case .fileUnavailable: "no picture file provided (try sharing from Photos)"
        case .unreadable: "could not read or copy the file (try sharing a new copy)"
        case .tooLarge: "picture size limit reached (share a smaller copy)"
        case .overShare: "share size limit reached (share in smaller batches)"
        }
    }
}

public extension ShareInbox.Staging {
    func finish(omissions: [Omission]) -> ShareFeedback {
        do {
            try publish()
            return .completed(saved: count, omissions: omissions)
        } catch {
            discard()
            return .publishFailed
        }
    }
}
