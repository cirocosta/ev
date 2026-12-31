public extension GitHub {
    struct Checks: Decodable, Sendable {
        public var headSha: String
        public var evaluatedSha: String
        public var source: String
        public var coverage: [String: String]
        public var missing: [Missing]
        /// `failed`, `pending`, `passed`, `empty`, `unknown`, or `partial`.
        public var summary: String
        public var checkRuns: [CheckRun]
        public var statuses: [Status]
    }

    struct Missing: Hashable, Decodable, Sendable {
        public var source: String
        public var error: String
    }

    struct CheckRun: Identifiable, Hashable, Decodable, Sendable {
        public var id: Int
        public var name: String
        public var provider: String
        public var status: String
        public var conclusion: String?
        public var outcome: String
        public var detailsUrl: String?
        public var actions: ActionsRun?
    }

    /// The workflow run, attempt and job behind an Actions check run.
    struct ActionsRun: Hashable, Decodable, Sendable {
        public var runId: Int
        public var jobId: Int
        public var attempt: Int?
        public var attempts: [Attempt]
    }

    struct Attempt: Hashable, Decodable, Sendable {
        public var attempt: Int
        public var jobId: Int
        public var status: String?
        public var conclusion: String?
    }

    struct Status: Identifiable, Hashable, Decodable, Sendable {
        public var id: Int
        public var name: String
        public var state: String
        public var outcome: String
        public var description: String?
        public var detailsUrl: String?
    }

    struct Job: Hashable, Decodable, Sendable {
        public var id: Int
        public var runId: Int
        public var attempt: Int
        public var name: String
        public var status: String
        public var conclusion: String?
        public var outcome: String
        public var htmlUrl: String?
        public var steps: [Step]
        public var failingStep: Int?

        public init(id: Int, runId: Int, attempt: Int, name: String, status: String, conclusion: String?) {
            self.id = id
            self.runId = runId
            self.attempt = attempt
            self.name = name
            self.status = status
            self.conclusion = conclusion
            outcome = conclusion == "success" ? "passed" : "failed"
            steps = []
        }
    }

    struct Step: Hashable, Decodable, Sendable {
        public var number: Int
        public var name: String
        public var status: String
        public var conclusion: String?
    }

    struct Annotation: Hashable, Decodable, Sendable {
        public var path: String?
        public var startLine: Int?
        public var level: String?
        public var title: String?
        public var message: String?
    }

    struct JobDetail: Decodable, Sendable {
        public var job: Job
        public var annotations: [Annotation]
    }

    /// A segment of a job's log, or why there is none: `readable`,
    /// `not_yet`, `inaccessible`, `unavailable`, `too_large` or `error`.
    struct Log: Decodable, Sendable {
        public var job: Job
        public var state: String
        public var segment: Segment?

        public init(job: Job, state: String, segment: Segment?) {
            self.job = job
            self.state = state
            self.segment = segment
        }
    }

    struct Segment: Hashable, Decodable, Sendable {
        public var offset: Int
        public var end: Int
        public var total: Int
        public var errorOffset: Int?
        public var text: String

        public init(offset: Int, end: Int, total: Int, errorOffset: Int?, text: String) {
            self.offset = offset
            self.end = end
            self.total = total
            self.errorOffset = errorOffset
            self.text = text
        }
    }
}
