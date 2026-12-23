import Foundation

public extension SessionInfo {
    /// One line of what a session is: a name and its value.
    struct Fact: Equatable, Sendable, Identifiable {
        public var name: String
        public var value: String

        public var id: String {
            name
        }
    }

    /// What the details page lists of the session, in the order it reads:
    /// where it works, then what it runs on, then who may do what. Only
    /// what the client already holds, and nothing that is empty. `machine`
    /// is what the app calls the machine that runs it, nil when it cannot
    /// tell: that is said, since a session always runs somewhere.
    func facts(machine: String?) -> [Fact] {
        let machine = machine.flatMap { $0.isEmpty ? nil : $0 } ?? "Unknown"
        let all = [
            Fact(name: "Project", value: projectName),
            Fact(name: "Repository", value: repo),
            // a general chat's directory is a hash: it says nothing.
            Fact(name: "Workspace", value: general ? "" : cwd),
            Fact(name: "Machine", value: machine),
            Fact(name: "Provider", value: provider),
            Fact(name: "Model", value: model),
            Fact(name: "Effort", value: effort.sentenceCased),
            Fact(name: "Permissions", value: permissions.replacingOccurrences(of: "-", with: " ").sentenceCased),
            Fact(name: "Controlled by", value: controller),
        ]
        return all.filter { !$0.value.isEmpty }
    }

    /// What the session is about, in the words there are: a person's
    /// description, else the observer's summary, else its briefing.
    var about: String {
        for text in [meta?.description, label?.summary, label?.briefing] {
            if let text = text?.trimmingCharacters(in: .whitespacesAndNewlines), !text.isEmpty {
                return text
            }
        }
        return ""
    }
}
