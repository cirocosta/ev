import EvKit
import ImageIO
import SwiftUI

/// The images sent with a message, a tile each under its bubble. A tile's
/// size comes from the dimensions saved with the attachment, so it holds
/// its place before, during and after its pixels arrive: nothing below it
/// moves, and the feed's anchor stays where it was (#1773).
struct SentPhotos: View {
    let client: EvClient
    let session: String
    let attachments: [Attachment]
    /// What each tile is called to VoiceOver, before its number.
    var name = "Sent image"

    var body: some View {
        Flow(spacing: Space.tight, lineSpacing: Space.tight) {
            ForEach(Array(attachments.enumerated()), id: \.offset) { index, attachment in
                SentPhotoTile(
                    client: client, session: session, attachment: attachment,
                    label: attachments.count == 1 ? name : "\(name) \(index + 1) of \(attachments.count)",
                    size: Self.tile(attachment, among: attachments.count)
                )
            }
        }
        // the flow centers its lines; sent things sit on the trailing side.
        .frame(maxWidth: .infinity, alignment: .trailing)
    }

    /// A tile's size in points: the image's own shape, kept between 1:2
    /// and 2:1 so a sliver stays a tile, and smaller when there are several.
    nonisolated static func tile(_ attachment: Attachment, among count: Int) -> CGSize {
        let side: CGFloat = count == 1 ? 200 : 110
        let aspect = attachment.width > 0 && attachment.height > 0
            ? min(2, max(0.5, CGFloat(attachment.width) / CGFloat(attachment.height)))
            : 1
        return aspect >= 1 ? CGSize(width: side, height: (side / aspect).rounded())
            : CGSize(width: (side * aspect).rounded(), height: side)
    }
}

private struct SentPhotoTile: View {
    let client: EvClient
    let session: String
    let attachment: Attachment
    let label: String
    let size: CGSize

    @State private var visible = false
    @State private var attempt = 0
    @State private var result: SentImages.Result?
    @State private var showing = false

    private struct Request: Equatable {
        let identity: SentImages.Identity
        let attempt: Int
    }

    var body: some View {
        let identity = SentImages.Identity(client: client, session: session, ref: attachment.ref, rendition: .tile)
        // a result read for another pairing or ref never paints here.
        let current = result?.matching(identity)
        Group {
            if let picture = current?.picture {
                Button { showing = true } label: {
                    Image(decorative: picture.image, scale: 1)
                        .resizable()
                        .scaledToFill()
                        .frame(width: size.width, height: size.height)
                        .contentShape(.rect)
                }
                .buttonStyle(.plain)
                .accessibilityLabel(label)
                .accessibilityHint("Opens a larger, zoomable preview")
            } else if let failure = current?.failure {
                unavailable(retry: failure == .unreached)
            } else {
                Image(systemName: "photo")
                    .foregroundStyle(Theme.inkDim)
                    .frame(width: size.width, height: size.height)
                    .accessibilityLabel("\(label), loading")
            }
        }
        .frame(width: size.width, height: size.height)
        .background(Theme.fill)
        .clipShape(.rect(cornerRadius: Radius.card))
        .onScrollVisibilityChange(threshold: 0.01) { visible = $0 }
        // only a tile on screen asks; lazy stack prefetch does not.
        .task(id: visible ? Request(identity: identity, attempt: attempt) : nil) {
            guard visible, current == nil else { return }
            let outcome = await SentImages.shared.image(identity, size: attachment.size, from: client)
            guard !Task.isCancelled else { return }
            result = outcome
        }
        // offscreen pixels belong to the bounded cache, not to the row.
        .onChange(of: visible) { _, now in
            if !now, !showing, current?.picture != nil {
                result = nil
            }
        }
        .onChange(of: identity) { showing = false }
        .fullScreenCover(isPresented: $showing) {
            if let picture = current?.picture {
                SentPhotoDetail(
                    identity: SentImages.Identity(
                        client: client, session: session, ref: attachment.ref, rendition: .detail
                    ),
                    client: client, size: attachment.size, thumbnail: picture.image, label: label
                )
            }
        }
    }

    /// Kept in the tile's place, labeled: a missing image is said to be
    /// missing, not left out.
    private func unavailable(retry: Bool) -> some View {
        VStack(spacing: Space.hair) {
            Image(systemName: "photo.badge.exclamationmark")
                .accessibilityHidden(true)
            Text("Image unavailable")
                .font(.caption2)
                .multilineTextAlignment(.center)
            if retry {
                Button("Retry") {
                    // the failure shown is this tile's; with it in place the
                    // new attempt would find a result and not ask again.
                    result = nil
                    attempt += 1
                }
                .font(.caption2.weight(.semibold))
                .buttonStyle(.borderless)
                .frame(minHeight: 44)
            }
        }
        .foregroundStyle(Theme.inkDim)
        .padding(Space.hair)
        .frame(width: size.width, height: size.height)
        .accessibilityElement(children: .combine)
        .accessibilityLabel("\(label) unavailable")
    }
}

/// The image larger, zoomable. The tile stays on screen until the larger
/// one arrives, and stays if it does not.
private struct SentPhotoDetail: View {
    let identity: SentImages.Identity
    let client: EvClient
    let size: UInt64
    let thumbnail: CGImage
    let label: String

    @Environment(\.dismiss) private var dismiss
    @State private var detail: SentImages.Result?

    var body: some View {
        NavigationStack {
            ZoomPreview(image: detail?.matching(identity)?.picture?.image ?? thumbnail)
                .accessibilityLabel(label)
                .navigationTitle(label)
                .navigationBarTitleDisplayMode(.inline)
                .toolbar {
                    ToolbarItem(placement: .cancellationAction) {
                        Button("Done") { dismiss() }
                    }
                }
        }
        .task(id: identity) {
            let outcome = await SentImages.shared.image(identity, size: size, from: client)
            if !Task.isCancelled, outcome.picture != nil {
                detail = outcome
            }
        }
    }
}

/// Decoded sent images, by pairing, session, ref and rendition. Reads of
/// the same image share one request; the bytes of the requests in flight
/// and the cost of the pixels kept are both bounded.
actor SentImages {
    static let shared = SentImages()

    enum Rendition: Int, Sendable {
        /// Pixels on the longer side: a tile at 3x, and a screen's worth.
        case tile = 640, detail = 2048
    }

    struct Identity: Hashable, Sendable {
        let scope: UUID
        let session: String
        let ref: String
        let rendition: Rendition

        init(client: EvClient, session: String, ref: String, rendition: Rendition) {
            scope = client.cacheScope
            self.session = session
            self.ref = ref
            self.rendition = rendition
        }
    }

    enum Failure: Sendable {
        /// The server answered that it has no such image, or bytes that
        /// are not one: asking again gives the same.
        case missing
        /// No answer, or a server that failed: another try may work.
        case unreached
    }

    struct Result: Sendable {
        let identity: Identity
        let picture: Picture?
        let failure: Failure?

        func matching(_ requested: Identity) -> Self? {
            identity == requested ? self : nil
        }
    }

    final class Picture: Sendable {
        let image: CGImage
        init(_ image: CGImage) {
            self.image = image
        }
    }

    typealias Fetch = @Sendable (EvClient, String, String) async throws -> Data

    private struct Flight {
        let id: UUID
        let task: Task<Result, Never>
        var readers: Set<UUID>
    }

    private let fetch: Fetch
    private let byteBudget: Int
    private var flights: [Identity: Flight] = [:]
    /// Bytes of the requests in flight, and the requests waiting for room.
    private var inFlight = 0
    private var parked: [(id: UUID, continuation: CheckedContinuation<Bool, Never>)] = []
    private let cache: NSCache<Key, Picture>

    init(
        byteBudget: Int = 32 << 20, costLimit: Int = 48 << 20,
        fetch: @escaping Fetch = { client, session, ref in try await client.blob(session, ref: ref) }
    ) {
        self.byteBudget = byteBudget
        self.fetch = fetch
        cache = NSCache()
        cache.totalCostLimit = costLimit
    }

    /// The image at its rendition, from the cache, a read in flight, or a
    /// new read. `size` is the attachment's recorded byte count.
    func image(_ identity: Identity, size: UInt64, from client: EvClient) async -> Result {
        if let picture = cache.object(forKey: Key(identity)) {
            return Result(identity: identity, picture: picture, failure: nil)
        }
        guard !Task.isCancelled else { return Result(identity: identity, picture: nil, failure: .unreached) }
        let reader = UUID()
        var flight = flights[identity] ?? start(identity, size: size, client: client)
        flight.readers.insert(reader)
        flights[identity] = flight
        let task = flight.task
        let id = flight.id
        return await withTaskCancellationHandler {
            let result = await task.value
            leave(identity, flight: id, reader: reader)
            return result
        } onCancel: {
            Task { await self.leave(identity, flight: id, reader: reader) }
        }
    }

    private func start(_ identity: Identity, size: UInt64, client: EvClient) -> Flight {
        // a size the record does not give counts as the most there can be.
        let bytes = size > 0 ? Int(min(size, UInt64(Attachable.bytes))) : Attachable.bytes
        let task = Task<Result, Never> {
            guard await admit(bytes) else { return Result(identity: identity, picture: nil, failure: .unreached) }
            defer { release(bytes) }
            do {
                let data = try await fetch(client, identity.session, identity.ref)
                guard let image = await Self.decode(data, within: identity.rendition.rawValue) else {
                    return Result(identity: identity, picture: nil, failure: .missing)
                }
                let picture = Picture(image)
                cache.setObject(picture, forKey: Key(identity), cost: image.bytesPerRow * image.height)
                return Result(identity: identity, picture: picture, failure: nil)
            } catch let error as EvError where (400 ..< 500).contains(error.status) && !Self.retryable(error.status) {
                return Result(identity: identity, picture: nil, failure: .missing)
            } catch {
                return Result(identity: identity, picture: nil, failure: .unreached)
            }
        }
        return Flight(id: UUID(), task: task, readers: [])
    }

    /// A refusal that says to come back later, not that the image is gone:
    /// a timeout, too early, or too many requests.
    nonisolated static func retryable(_ status: Int) -> Bool {
        [408, 425, 429].contains(status)
    }

    private func leave(_ identity: Identity, flight id: UUID, reader: UUID) {
        guard var flight = flights[identity], flight.id == id else { return }
        flight.readers.remove(reader)
        if flight.readers.isEmpty {
            // nobody shows it any more: its request is not finished for nothing.
            flights.removeValue(forKey: identity)
            flight.task.cancel()
        } else {
            flights[identity] = flight
        }
    }

    /// Waits until `bytes` fit in the budget; one request always may run,
    /// however large. False when the waiter was cancelled.
    private func admit(_ bytes: Int) async -> Bool {
        while inFlight > 0, inFlight + bytes > byteBudget {
            let id = UUID()
            let woken = await withTaskCancellationHandler {
                await withCheckedContinuation { parked.append((id, $0)) }
            } onCancel: {
                Task { await self.unpark(id) }
            }
            guard woken, !Task.isCancelled else { return false }
        }
        guard !Task.isCancelled else { return false }
        inFlight += bytes
        return true
    }

    private func release(_ bytes: Int) {
        inFlight -= bytes
        let waiting = parked
        parked.removeAll()
        for waiter in waiting {
            waiter.continuation.resume(returning: true)
        }
    }

    private func unpark(_ id: UUID) {
        if let index = parked.firstIndex(where: { $0.id == id }) {
            parked.remove(at: index).continuation.resume(returning: false)
        }
    }

    #if DEBUG
        var bytesInFlight: Int {
            inFlight
        }

        var flightCount: Int {
            flights.count
        }
    #endif

    /// Decoded straight to at most `side` pixels, the right way up, off
    /// the main actor and off this one.
    @concurrent
    private nonisolated static func decode(_ data: Data, within side: Int) async -> CGImage? {
        guard let source = CGImageSourceCreateWithData(
            data as CFData,
            [kCGImageSourceShouldCache: false] as CFDictionary
        )
        else { return nil }
        return CGImageSourceCreateThumbnailAtIndex(source, 0, [
            kCGImageSourceCreateThumbnailFromImageAlways: true,
            kCGImageSourceCreateThumbnailWithTransform: true,
            kCGImageSourceThumbnailMaxPixelSize: side,
            kCGImageSourceShouldCacheImmediately: true,
        ] as CFDictionary)
    }

    private final class Key: NSObject {
        let identity: Identity

        init(_ identity: Identity) {
            self.identity = identity
        }

        override var hash: Int {
            identity.hashValue
        }

        override func isEqual(_ object: Any?) -> Bool {
            (object as? Key)?.identity == identity
        }
    }
}
