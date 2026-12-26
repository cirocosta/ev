import Foundation

public extension GitHub {
    /// A way to merge, by the name GitHub and the server use.
    enum MergeMethod: String, CaseIterable, Identifiable, Sendable {
        case squash, merge, rebase

        public var id: Self {
            self
        }

        public var title: String {
            switch self {
            case .squash: "Squash"
            case .merge: "Merge commit"
            case .rebase: "Rebase"
            }
        }
    }

    /// GitHub's word on merging, as a person needs it.
    enum MergeStanding: Hashable, Sendable {
        case ready
        case checksNotPassed
        /// Not possible now, and why.
        case held(String)
        /// GitHub still computes it, and decides when asked to merge.
        case unknown

        init(_ state: String?, base: String) {
            self = switch state {
            case "clean", "has_hooks": .ready
            case "unstable": .checksNotPassed
            case "dirty": .held("Conflicts with \(base)")
            case "behind": .held("Behind \(base): update the branch first")
            case "blocked": .held("Reviews or checks required by the branch are missing")
            default: .unknown
            }
        }

        public var text: String? {
            switch self {
            case .ready: "Ready to merge"
            case .checksNotPassed: "Some checks have not passed"
            case let .held(why): why
            case .unknown: nil
            }
        }
    }

    /// A merge of the commit that was read into the branch that was read:
    /// a later push, or another base, makes the server refuse it.
    struct MergeOffer: Hashable, Identifiable, Sendable {
        public var id: Self {
            self
        }

        public let number: Int
        public let head: String
        public let base: String
        public let methods: [MergeMethod]
        public let standing: MergeStanding

        public var possible: Bool {
            if case .held = standing {
                false
            } else {
                true
            }
        }

        public func operation(id: String, method: MergeMethod) -> Operation {
            var operation = Operation(id: id, kind: "pull.merge")
            operation.number = number
            operation.commitId = head
            operation.base = base
            operation.mergeMethod = method.rawValue
            return operation
        }
    }
}

public extension GitHub.Detail {
    /// Nil when there is nothing to merge or the server's account may not.
    var mergeOffer: GitHub.MergeOffer? {
        let methods = GitHub.MergeMethod.allCases.filter { mergeMethods?.contains($0.rawValue) == true }
        guard item.kind == .pull, item.state == "open", item.actions?.merge == true, !methods.isEmpty,
              let head = item.head?.sha, !head.isEmpty, let base = item.base?.ref, !base.isEmpty
        else { return nil }
        return GitHub.MergeOffer(
            number: item.number, head: head, base: base, methods: methods,
            standing: GitHub.MergeStanding(item.mergeableState, base: base)
        )
    }
}
