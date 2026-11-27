import Foundation

public extension GitHub {
    /// A picker visit owns one paged index. Page reads and
    /// typing can overlap without sorting or searching on the main actor.
    actor LabelCatalog {
        private var byName: [String: Label]
        private var ordered: [Label]?

        public init(selected: Set<String>) {
            byName = Dictionary(uniqueKeysWithValues: selected.map { ($0, Label(name: $0)) })
        }

        public func append(_ labels: [Label]) {
            for label in labels {
                byName[label.name] = label
            }
            ordered = nil
        }

        public func matches(_ query: String, limit: Int) throws -> LabelMatches {
            try Task.checkCancellation()
            let all = ordered ?? byName.values.sorted {
                let comparison = $0.name.localizedStandardCompare($1.name)
                return comparison == .orderedSame ? $0.name < $1.name : comparison == .orderedAscending
            }
            ordered = all
            var result: [Label] = []
            for label in all {
                try Task.checkCancellation()
                guard query.isEmpty || label.name.localizedStandardContains(query) else { continue }
                guard result.count < limit else { return LabelMatches(labels: result, more: true) }
                result.append(label)
            }
            return LabelMatches(labels: result, more: false)
        }
    }

    struct LabelMatches: Sendable {
        public let labels: [Label]
        public let more: Bool
    }
}
