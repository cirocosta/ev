import EvKit
import SwiftUI

/// One sheet lifetime, one parent journal life. Ephemeral reads never
/// adopt the status of a replacement page, pairing or child binding.
struct LinkedScope: Equatable {
    let endpoint: Endpoint
    let parent: String
    let incarnation: String
    let lineage: String
    let epoch: Int
    var visibilityEpoch: Int = 0

    func request(_ children: [String]) -> LinkedStatusRequest? {
        LinkedStatusRequest(parent: parent, incarnation: incarnation, lineage: lineage, children: children)
    }
}

/// A bounded fair walk over the current compact membership, not the feed.
struct LinkedBatches {
    private var next = 0

    mutating func take(_ children: [LinkedChild]) -> [LinkedChild] {
        let candidates = children.filter { !$0.finished && $0.local }
        guard !candidates.isEmpty else { next = 0; return [] }
        let offset = next % candidates.count
        let batch = Array(candidates[offset ..< min(offset + 20, candidates.count)])
        next = (offset + batch.count) % candidates.count
        return batch
    }
}

struct LinkedObservations {
    typealias Instant = ContinuousClock.Instant
    struct Receipt {
        let scope: LinkedScope
        let binding: LinkedChild
        let status: LinkedWorkerStatus
        let expires: Instant
    }

    private(set) var receipts: [String: Receipt] = [:]
    static let ttl: Duration = .seconds(5)
    var expiry: Instant? {
        receipts.values.map(\.expires).min()
    }

    mutating func expire(_ now: Instant) {
        receipts = receipts.filter { $0.value.expires > now }
    }

    mutating func receive(
        _ response: LinkedStatusResponse?, request: LinkedStatusRequest,
        scope: LinkedScope, currentScope: LinkedScope?, bindings: [LinkedChild],
        current: [LinkedChild], started: Instant, now: Instant
    ) {
        guard currentScope == scope else { return }
        let expires = started.advanced(by: Self.ttl)
        let rows = response.flatMap { $0.matches(request) ? $0.children : nil }
        for binding in bindings where current.contains(binding) {
            receipts.removeValue(forKey: binding.id)
            guard now < expires, !binding.finished,
                  let status = rows?.first(where: { $0.session == binding.id })?.status,
                  status != .unknown else { continue }
            receipts[binding.id] = Receipt(scope: scope, binding: binding, status: status, expires: expires)
        }
    }

    func status(_ child: LinkedChild, scope: LinkedScope?, now: Instant) -> LinkedWorkerStatus {
        guard let receipt = receipts[child.id], receipt.scope == scope,
              receipt.binding == child, receipt.expires > now else { return .unknown }
        return receipt.status
    }
}

struct LinkedNavigation {
    let scope: LinkedScope
    let binding: LinkedChild
    let childLife: String
    let expires: ContinuousClock.Instant

    static func verified(
        _ info: SessionInfo, scope: LinkedScope, binding: LinkedChild, started: ContinuousClock.Instant,
        now: ContinuousClock.Instant
    ) -> Self? {
        guard info.id == binding.id, LinkedStatusRequest.validID(info.incarnation), binding.local,
              info.parent?.session == scope.parent, info.parent?.call == binding.call,
              info.parent?.machine == "", now < started.advanced(by: LinkedObservations.ttl) else { return nil }
        return Self(
            scope: scope,
            binding: binding,
            childLife: info.incarnation,
            expires: started.advanced(by: LinkedObservations.ttl)
        )
    }
}

/// The sheet hands navigation off at most once. A held check cannot
/// open after another tap has already consumed the sheet.
struct LinkedOpenSelection {
    private(set) var pending: LinkedChild?
    private(set) var consumed = false

    mutating func queue(_ child: LinkedChild) {
        guard !consumed else { return }
        pending = child
    }

    mutating func clear() {
        pending = nil
    }

    mutating func consume() -> Bool {
        guard !consumed else { return false }
        pending = nil
        consumed = true
        return true
    }
}

struct LinkedSessionsSection: View {
    let model: SessionModel
    @Environment(SessionsModel.self) private var sessions: SessionsModel?
    @Environment(\.openSession) private var openSession
    @Environment(\.dismiss) private var dismiss
    @Environment(\.scenePhase) private var scenePhase
    @Environment(\.dynamicTypeSize) private var typeSize

    @State private var observations = LinkedObservations()
    @State private var navigation: [String: LinkedNavigation] = [:]
    @State private var visible: [String: Int] = [:]
    @State private var expanded = false
    @State private var selection = LinkedOpenSelection()
    @State private var batches = LinkedBatches()
    @State private var navNext = 0
    @State private var unsupported: LinkedScope?
    @State private var pollScope: LinkedScope?
    @State private var polling = false
    @State private var now = ContinuousClock.now
    @State private var active = false
    @State private var visibilityEpoch = 0

    // The fixture uses the exact sheet and typed response; production uses
    // only the page's existing client.
    var observe: ((LinkedStatusRequest) async throws -> LinkedStatusResponse)?
    var verify: ((String) async throws -> SessionInfo)?

    private var scope: LinkedScope? {
        guard active, model.caughtUp, model.connection == .live, model.pairingAvailable(),
              let lineage = model.lineage else { return nil }
        let value = LinkedScope(
            endpoint: model.client.endpoint, parent: model.id, incarnation: model.transcript.incarnation,
            lineage: lineage, epoch: model.linkedEpoch, visibilityEpoch: visibilityEpoch
        )
        guard LinkedStatusRequest.validID(value.parent), LinkedStatusRequest.validID(value.incarnation),
              LinkedStatusRequest.validID(value.lineage) else { return nil }
        return value
    }

    private var expiry: ContinuousClock.Instant? {
        ([observations.expiry] + navigation.values.map { Optional($0.expires) }).compactMap(\.self).min()
    }

    private func canOpen(_ child: LinkedChild) -> Bool {
        guard openSession != nil, let receipt = navigation[child.id] else { return false }
        return receipt.scope == scope && receipt.binding == child && receipt.expires > .now
    }

    var body: some View {
        let children = model.linkedChildren
        let finished = children.filter(\.finished)
        let unresolved = children.filter { !$0.finished }
        // A single clock reading per projection: expiry crossing while
        // constructing rows cannot put one child in two groups.
        let sampled = max(now, .now)
        let current = scope
        let statuses = Dictionary(uniqueKeysWithValues: unresolved.map {
            ($0.id, observations.status($0, scope: current, now: sampled))
        })
        let running = unresolved.filter { statuses[$0.id] == .running }
        let waiting = unresolved.filter { statuses[$0.id] == .approval || statuses[$0.id] == .question }
        let unknown = unresolved.filter { statuses[$0.id] == .unknown }

        if !children.isEmpty {
            VStack(alignment: .leading, spacing: Space.close) {
                let header = typeSize.isAccessibilitySize
                    ? AnyLayout(VStackLayout(alignment: .leading, spacing: Space.hair))
                    : AnyLayout(HStackLayout(alignment: .firstTextBaseline, spacing: Space.close))
                header {
                    Text("Linked sessions")
                        .font(.headline)
                        .accessibilityAddTraits(.isHeader)
                    if !typeSize.isAccessibilitySize {
                        Spacer(minLength: Space.close)
                    }
                    Text("\(running.count) observed running")
                        .font(.caption)
                        .foregroundStyle(Theme.inkDim)
                }
                LazyVStack(alignment: .leading, spacing: Space.item) {
                    ForEach(running) { row($0, observed: .running) }
                    if !waiting.isEmpty {
                        groupTitle("Waiting")
                        ForEach(waiting) { row($0, observed: statuses[$0.id] ?? .unknown) }
                    }
                    if !unknown.isEmpty {
                        groupTitle("Status unknown")
                        ForEach(unknown) { row($0, observed: .unknown) }
                    }
                    if !finished.isEmpty {
                        DisclosureGroup("Finished (\(finished.count))", isExpanded: $expanded) {
                            ForEach(finished) { row($0, observed: .unknown) }
                        }
                        .font(.callout)
                    }
                }
            }
            .onChange(of: scenePhase, initial: true) { _, phase in
                let next = phase == .active
                guard active != next else { return }
                active = next
                visibilityEpoch += 1
                observations = LinkedObservations()
                navigation = [:]
                selection.clear()
            }
            .task { await poll() }
            // The nearest monotonic expiry is independent of the network
            // request (which may suspend for much longer than five seconds).
            .task(id: expiry) {
                guard let expiry else { return }
                do { try await ContinuousClock().sleep(until: expiry) } catch { return }
                now = .now
                observations.expire(now)
                navigation = navigation.filter { $0.value.expires > now }
            }
        }
    }

    private func groupTitle(_ title: String) -> some View {
        Text(title).font(.caption.weight(.semibold))
            .foregroundStyle(Theme.inkDim)
            .accessibilityAddTraits(.isHeader)
    }

    private func row(_ child: LinkedChild, observed: LinkedWorkerStatus) -> some View {
        let linked = canOpen(child)
        return Group {
            if linked {
                Button {
                    // The click is for this rendered binding. Revalidate
                    // if its receipt expired before the action dispatched.
                    if !openOnce(child) {
                        selection.queue(child)
                    }
                } label: { label(child, observed: observed, linked: true) }
                    .buttonStyle(.plain)
                    .accessibilityElement(children: .ignore)
                    .accessibilityLabel(accessible(child, observed: observed))
                    .accessibilityAddTraits(.isButton)
                    .accessibilityHint("Opens the agent's session")
                    .accessibilityIdentifier("linked-\(child.id)")
            } else {
                label(child, observed: observed, linked: false)
                    .accessibilityElement(children: .ignore)
                    .accessibilityLabel(accessible(child, observed: observed))
                    .accessibilityIdentifier("linked-\(child.id)")
            }
        }
        // A row moving groups can appear in its new position before the
        // previous position disappears. Keep the balanced observations.
        .onAppear { visible[child.id, default: 0] += 1 }
        .onDisappear {
            if let count = visible[child.id], count > 1 {
                visible[child.id] = count - 1
            } else {
                visible.removeValue(forKey: child.id)
            }
        }
    }

    private func words(_ child: LinkedChild, observed: LinkedWorkerStatus) -> (title: String, details: [String]) {
        let word = child
            .finished ? (child.status == "done" ? "Done" : child.status == "error" ? "Failed" : "Interrupted") : {
                switch observed {
                case .running: "Running"
                case .approval: "Waiting for approval"
                case .question: "Waiting for answer"
                case .unknown: "Status unknown"
                }
            }()
        let machine = child.machine.flatMap { $0.isEmpty ? sessions?.name(of: model.client.endpoint.baseURL) : $0 }
        let title = child.task.isEmpty ? child.id : child.task
        return (title, [word, machine].compactMap(\.self))
    }

    private func accessible(_ child: LinkedChild, observed: LinkedWorkerStatus) -> String {
        let words = words(child, observed: observed)
        return ([words.title] + words.details).joined(separator: ", ")
    }

    private func label(_ child: LinkedChild, observed: LinkedWorkerStatus, linked: Bool) -> some View {
        let words = words(child, observed: observed)
        return HStack(spacing: Space.close) {
            VStack(alignment: .leading, spacing: Space.hair) {
                Text(words.title).font(.callout)
                Text(words.details.joined(separator: " · "))
                    .font(.caption)
                    .foregroundStyle(Theme.inkDim)
            }
            Spacer(minLength: Space.close)
            if linked {
                Image(systemName: "chevron.right").font(.caption.weight(.semibold))
                    .foregroundStyle(Theme.inkDim)
                    .accessibilityHidden(true)
            }
        }
        .contentShape(.rect)
        .padding(.vertical, 4)
    }

    private func openOnce(_ child: LinkedChild) -> Bool {
        guard let openSession, canOpen(child), model.linkedChildren.contains(child),
              selection.consume() else { return false }
        dismiss()
        openSession(SessionRef(server: model.client.endpoint.baseURL, id: child.id))
        return true
    }

    private func poll() async {
        // A replacement task cannot start another read while the cancelled
        // task is still waiting for its transport to unwind.
        while polling {
            do { try await Task.sleep(for: .milliseconds(50)) } catch { return }
        }
        guard !Task.isCancelled else { return }
        polling = true
        defer { polling = false }
        while !Task.isCancelled, !selection.consumed {
            let current = scope
            if pollScope != current {
                pollScope = current
                observations = LinkedObservations()
                navigation = [:]
                selection.clear()
                batches = LinkedBatches()
                navNext = 0
            }
            if let current {
                if unsupported != current {
                    let batch = batches.take(model.linkedChildren)
                    if let request = current.request(batch.map(\.id)) {
                        let started = ContinuousClock.now
                        var response: LinkedStatusResponse?
                        do {
                            if let observe {
                                response = try await observe(request)
                            } else {
                                response = try await model.client.linkedStatus(request)
                            }
                        } catch let error as EvError where error.status == 404 {
                            if scope == current, !Task.isCancelled {
                                unsupported = current
                                observations = LinkedObservations()
                            }
                        } catch {}
                        guard !Task.isCancelled else { return }
                        now = .now
                        observations.receive(
                            response, request: request, scope: current, currentScope: scope,
                            bindings: batch, current: model.linkedChildren, started: started, now: now
                        )
                    }
                }
                // One separate, passive visible-row verification at a time.
                // Its ordinary summary status is never used for liveness.
                if scope == current, openSession != nil, !Task.isCancelled, !selection.consumed {
                    let rows = model.linkedChildren.filter { $0.local && visible[$0.id, default: 0] > 0 }
                    let wanted = selection.pending.flatMap { rows.contains($0) ? $0 : nil }
                    if !rows.isEmpty {
                        let candidate = wanted ?? rows[navNext % rows.count]
                        navNext = (navNext + 1) % rows.count
                        let started = ContinuousClock.now
                        let info: SessionInfo?
                        do {
                            if let verify {
                                info = try await verify(candidate.id)
                            } else {
                                info = try await model.client.session(candidate.id)
                            }
                        } catch { info = nil }
                        guard !Task.isCancelled else { return }
                        if scope == current, model.linkedChildren.contains(candidate) {
                            navigation[candidate.id] = info.flatMap {
                                LinkedNavigation.verified(
                                    $0,
                                    scope: current,
                                    binding: candidate,
                                    started: started,
                                    now: .now
                                )
                            }
                            if selection.pending == candidate {
                                selection.clear()
                                if openOnce(candidate) {
                                    return
                                }
                            }
                        }
                    }
                }
            }
            do { try await Task.sleep(for: .seconds(2)) } catch { return }
        }
    }
}
