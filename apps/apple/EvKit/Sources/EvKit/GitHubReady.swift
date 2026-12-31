import Foundation

// Marking a draft pull request ready (#1875): eligibility read apart
// from the detail, and what a status check may say about the write.

public extension GitHub {
    /// One pull request as one viewer read it.
    struct ReadyKey: Hashable, Sendable {
        public var repository: Repository
        public var number: Int
        public var viewer: String

        public init(repository: Repository, number: Int, viewer: String) {
            self.repository = repository
            self.number = number
            self.viewer = viewer
        }
    }

    /// Eligibility read after the detail renders. Only the answer to the
    /// newest ask is kept, and it shows only for the key it was asked
    /// for: a late answer for another pull request or viewer never
    /// enables the action.
    struct ReadyGate: Sendable {
        private var asked: (key: ReadyKey, serial: Int)?
        private var held: (key: ReadyKey, eligibility: ReadyEligibility)?
        private var serial = 0

        public init() {}

        public mutating func ask(_ key: ReadyKey) -> Int {
            serial += 1
            asked = (key, serial)
            if held?.key != key {
                held = nil
            }
            return serial
        }

        /// False when the answer is not for the newest ask.
        @discardableResult
        public mutating func apply(_ key: ReadyKey, _ serial: Int, _ check: ReadyCheck?) -> Bool {
            guard let asked, asked.key == key, asked.serial == serial else { return false }
            self.asked = nil
            held = check.flatMap { $0.number == key.number ? $0.ready : nil }.map { (key, $0) }
            return true
        }

        public func eligibility(for key: ReadyKey?) -> ReadyEligibility? {
            guard let key, let held, held.key == key else { return nil }
            return held.eligibility
        }
    }

    /// What the detail says about this device's mark-ready write. Every
    /// receipt is in the past tense: the badge above shows the pull
    /// request as read now.
    enum ReadyNotice: Equatable, Sendable {
        case marked
        case alreadyReady
        case found
        case earlier
        /// The owner recorded the write and never sent it.
        case queued
        /// The owner has no record of the write.
        case missing
        case unknown(observation: String?)
        case refused(String)
        case unverified
        case unreachable

        public init(_ status: OperationStatus) {
            switch status.phase {
            case "applied" where status.historical == true:
                self = .earlier
            case "applied":
                switch status.receipt?.readyOutcome {
                case "already_ready": self = .alreadyReady
                case "ready_on_github": self = .found
                default: self = .marked
                }
            case "rejected":
                self = .refused(status.error?.message ?? "GitHub declined the action.")
            case "queued":
                self = .queued
            default:
                self = .unknown(observation: status.readyObservation)
            }
        }

        /// The owner recorded the write and never sent it: Resume sends
        /// that same request once, after the owner checks the pull
        /// request and viewer again.
        public var resumable: Bool {
            self == .queued
        }

        /// The outcome cannot be established: the person may give up on
        /// the request. Sending anew is then their choice, under a new id,
        /// from the pull request as read again.
        public var forgettable: Bool {
            switch self {
            case .missing, .unknown: true
            default: false
            }
        }

        /// The text under the badge, or nil: a receipt is hidden while
        /// the pull request reads as a draft again.
        public func text(state: String?) -> String? {
            switch self {
            case .marked, .alreadyReady, .found, .earlier:
                guard state != "draft" else { return nil }
                return switch self {
                case .marked: "Marked ready for review."
                case .alreadyReady: "It was already ready for review."
                case .found: "GitHub showed it ready for review when checked."
                default: "Marked ready for review earlier."
                }
            case .queued:
                return "The owner recorded this request but did not send it. "
                    + "Resume checks the pull request again and sends it once."
            case .missing:
                return "The owner has no record of this request, so whether it reached GitHub "
                    + "cannot be established. Nothing was sent again."
            case let .unknown(observation):
                let seen = switch observation {
                case "still_draft": " GitHub still shows a draft."
                case "closed": " GitHub shows it closed."
                case "merged": " GitHub shows it merged."
                default: ""
                }
                return "Outcome unconfirmed.\(seen) Check Status to verify."
            case let .refused(message):
                return message
            case .unverified:
                return "Could not verify the request. Nothing was sent again."
            case .unreachable:
                return "Outcome unconfirmed. Check Status to verify."
            }
        }
    }
}
