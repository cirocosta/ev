import EvKit
import ImageIO
import SwiftUI
import UIKit

/// The footprint does not depend on the image's aspect ratio, or on whether
/// the server can draw it. Lazy stack prefetch does not start a request.
struct VisualPreviewRow: View {
    let client: EvClient
    enum Origin {
        case journal(session: String, sequence: UInt64, offset: Int)
        case mermaid(Data)
    }

    let origin: Origin
    let language: String
    let source: String
    var load: @Sendable (VisualPreviewIdentity, EvClient) async throws -> PreviewPicture = { identity, client in
        try await PreviewImages.shared.image(identity, from: client)
    }

    @Environment(\.colorScheme) private var colorScheme
    @ScaledMetric(relativeTo: .body) private var messageHeight: CGFloat = 110
    @State private var visible = false
    @State private var attempt = 0
    @State private var result: VisualPreviewResult?
    @State private var showingPreview = false
    @State private var showingSource = false

    var body: some View {
        let feed = identity(.feed)
        let current = result?.matching(feed)
        VStack(alignment: .leading, spacing: Space.close) {
            Group {
                if let picture = current?.picture {
                    Button { showingPreview = true } label: {
                        // the picture's own ground, carried to the edges of
                        // its place: a wide diagram or a tall one then sits
                        // in a card, not as a patch on the page.
                        Image(decorative: picture.image, scale: 1)
                            .resizable()
                            .scaledToFit()
                            .padding(Space.close)
                            .frame(maxWidth: .infinity, maxHeight: .infinity)
                            .background(picture.ground.map { Color(cgColor: $0) } ?? Theme.fill)
                            .clipShape(.rect(cornerRadius: Radius.card))
                            .contentShape(.rect)
                    }
                    .buttonStyle(.plain)
                    .accessibilityLabel("Open \(language) preview")
                } else if let again = current?.again {
                    VStack(spacing: Space.close) {
                        Text(again == .busy ? "Preview is busy" : "Preview could not be loaded")
                            .font(.aside)
                            .multilineTextAlignment(.center)
                        Button("Retry Preview") {
                            result = nil
                            attempt += 1
                        }
                        .buttonStyle(.borderless)
                        .frame(minHeight: 44)
                    }
                    .padding(Space.block)
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
                    .background(Theme.fill, in: .rect(cornerRadius: Radius.card))
                } else if current != nil {
                    CodeBlock(language: language, code: source, compact: true)
                } else {
                    Label("\(language) preview", systemImage: "photo")
                        .foregroundStyle(Theme.inkDim)
                        .frame(maxWidth: .infinity, maxHeight: .infinity)
                        .background(Theme.fill, in: .rect(cornerRadius: Radius.card))
                }
            }
            .frame(height: max(180, messageHeight), alignment: .top)
            .clipped()
            // small words, a full finger's target: the target reaches past
            // the words' own lines without moving what is around them.
            Button("View Source") { showingSource = true }
                .buttonStyle(.borderless)
                .font(.footnote)
                .padding(.vertical, 14)
                .padding(.trailing, Space.close)
                .contentShape(.rect)
                .padding(.vertical, -14)
        }
        .onScrollVisibilityChange(threshold: 0.01) { visible = $0 }
        .onChange(of: visible || showingPreview) { _, displayingImage in
            // one long comment retains its block views while scrolling.
            // offscreen pixels belong to the bounded cache.
            if case .mermaid = origin, !displayingImage, result?.picture != nil {
                result = nil
            }
        }
        .task(id: visible ? Request(identity: feed, attempt: attempt) : nil) {
            guard visible, current == nil else { return }
            do {
                let picture = try await load(feed, client)
                try Task.checkCancellation()
                if case .mermaid = origin, !visible {
                    return
                }
                result = VisualPreviewResult(identity: feed, picture: picture)
            } catch {
                guard !Task.isCancelled else { return }
                result = VisualPreviewResult(identity: feed, picture: nil, again: .after(error))
            }
        }
        .sheet(isPresented: $showingSource) {
            FullText(title: language, text: source)
        }
        .onChange(of: feed) { showingPreview = false }
        .fullScreenCover(isPresented: $showingPreview) {
            if let picture = current?.picture {
                VisualPreviewDetail(
                    client: client, identity: identity(.detail), thumbnail: picture.image,
                    language: language, source: source
                )
            }
        }
    }

    private struct Request: Equatable {
        let identity: VisualPreviewIdentity
        let attempt: Int
    }

    private func identity(_ size: VisualPreviewLocator.Size) -> VisualPreviewIdentity {
        let theme: VisualPreviewLocator.Theme = colorScheme == .dark ? .dark : .light
        switch origin {
        case let .journal(session, sequence, offset):
            let locator = VisualPreviewLocator(
                session: session, sequence: sequence, offset: offset, size: size, theme: theme
            )
            return VisualPreviewIdentity(client: client, locator: locator)
        case let .mermaid(source):
            return VisualPreviewIdentity(client: client, request: .mermaid(source, size, theme))
        }
    }
}

/// The diagram remains available on older servers and for longer sources.
struct MermaidSourceRow: View {
    let source: String
    @State private var showingSource = false

    var body: some View {
        Button { showingSource = true } label: {
            Label("View Mermaid Source", systemImage: "point.3.connected.trianglepath.dotted")
                .font(.subheadline)
                .frame(maxWidth: .infinity, minHeight: 44, alignment: .leading)
                .padding(.horizontal, Space.block)
                .background(Theme.fill, in: .rect(cornerRadius: Radius.card))
                .contentShape(.rect)
        }
        .buttonStyle(.plain)
        .sheet(isPresented: $showingSource) {
            FullText(title: "Mermaid", text: source)
        }
    }
}

/// A preview is only reusable within the connection that resolved it.
struct VisualPreviewIdentity: Hashable, Sendable {
    enum Request: Hashable, Sendable {
        case journal(VisualPreviewLocator)
        case mermaid(Data, VisualPreviewLocator.Size, VisualPreviewLocator.Theme)
    }

    let scope: UUID
    let request: Request

    init(client: EvClient, request: Request) {
        scope = client.cacheScope
        self.request = request
    }

    init(client: EvClient, locator: VisualPreviewLocator) {
        self.init(client: client, request: .journal(locator))
    }
}

/// The image and the color behind it are prepared together before display.
final class PreviewPicture: Sendable {
    let image: CGImage
    /// The color the picture is drawn on, read once from its corner.
    let ground: CGColor?

    init(_ image: CGImage) {
        self.image = image
        ground = Self.ground(of: image)
    }

    /// The corner pixel's color, when it is opaque.
    static func ground(of image: CGImage) -> CGColor? {
        var pixel = [UInt8](repeating: 0, count: 4)
        let space = CGColorSpace(name: CGColorSpace.sRGB) ?? CGColorSpaceCreateDeviceRGB()
        guard let corner = image.cropping(to: CGRect(x: 0, y: 0, width: 1, height: 1)),
              let context = CGContext(
                  data: &pixel, width: 1, height: 1, bitsPerComponent: 8, bytesPerRow: 4, space: space,
                  bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue
              )
        else { return nil }
        context.draw(corner, in: CGRect(x: 0, y: 0, width: 1, height: 1))
        guard pixel[3] == 255 else { return nil }
        let parts = pixel.map { CGFloat($0) / 255 }
        return CGColor(colorSpace: space, components: parts)
    }
}

struct VisualPreviewResult: Sendable {
    let identity: VisualPreviewIdentity
    let picture: PreviewPicture?
    var again: Again?

    init(identity: VisualPreviewIdentity, picture: PreviewPicture?, again: Again? = nil) {
        self.identity = identity
        self.picture = picture
        self.again = again
    }

    /// Why a preview that did not come may still come when asked again.
    /// A server that answers that the block cannot be drawn, or that its
    /// session is not loaded, has given its word: the source stands, and
    /// nothing is asked again.
    enum Again: Sendable {
        case busy, unreached

        static func after(_ error: Error) -> Self? {
            guard let refusal = error as? EvError else { return .unreached }
            if refusal.status == 503, refusal.code == "visual_preview_busy" {
                return .busy
            }
            // a session that is not loaded is not woken for a picture.
            if refusal.code == "visual_preview_dormant" {
                return nil
            }
            // a gateway or a server that failed, not one that refused.
            return refusal.status >= 500 ? .unreached : nil
        }
    }

    func matching(_ requested: VisualPreviewIdentity) -> Self? {
        identity == requested ? self : nil
    }
}

private struct VisualPreviewDetail: View {
    let client: EvClient
    let identity: VisualPreviewIdentity
    let thumbnail: CGImage
    let language: String
    let source: String

    @Environment(\.dismiss) private var dismiss
    @State private var detail: VisualPreviewResult?
    @State private var showingSource = false

    var body: some View {
        NavigationStack {
            ZoomPreview(image: detail?.matching(identity)?.picture?.image ?? thumbnail)
                .accessibilityLabel("\(language) preview")
                .navigationTitle(language)
                .navigationBarTitleDisplayMode(.inline)
                .toolbar {
                    ToolbarItem(placement: .cancellationAction) {
                        Button("Done") { dismiss() }
                    }
                    ToolbarItem(placement: .primaryAction) {
                        Button("View Source") { showingSource = true }
                    }
                }
        }
        .task(id: identity) {
            // A failed or slow detail request does not replace the thumbnail.
            let picture = try? await PreviewImages.shared.image(identity, from: client)
            if let picture, !Task.isCancelled {
                detail = VisualPreviewResult(identity: identity, picture: picture)
            }
        }
        .sheet(isPresented: $showingSource) {
            FullText(title: language, text: source)
        }
    }
}

/// The image view fits the viewport at 1x and keeps its zoom when detail arrives.
private struct ZoomPreview: UIViewRepresentable {
    let image: CGImage

    func makeCoordinator() -> Coordinator {
        Coordinator()
    }

    func makeUIView(context: Context) -> UIScrollView {
        let scroll = UIScrollView()
        scroll.maximumZoomScale = 5
        scroll.delegate = context.coordinator
        let picture = context.coordinator.picture
        picture.contentMode = .scaleAspectFit
        picture.translatesAutoresizingMaskIntoConstraints = false
        scroll.addSubview(picture)
        NSLayoutConstraint.activate([
            picture.leadingAnchor.constraint(equalTo: scroll.contentLayoutGuide.leadingAnchor),
            picture.trailingAnchor.constraint(equalTo: scroll.contentLayoutGuide.trailingAnchor),
            picture.topAnchor.constraint(equalTo: scroll.contentLayoutGuide.topAnchor),
            picture.bottomAnchor.constraint(equalTo: scroll.contentLayoutGuide.bottomAnchor),
            picture.widthAnchor.constraint(equalTo: scroll.frameLayoutGuide.widthAnchor),
            picture.heightAnchor.constraint(equalTo: scroll.frameLayoutGuide.heightAnchor),
        ])
        return scroll
    }

    func updateUIView(_: UIScrollView, context: Context) {
        let picture = context.coordinator.picture
        if picture.image?.cgImage !== image {
            picture.image = UIImage(cgImage: image)
        }
    }

    final class Coordinator: NSObject, UIScrollViewDelegate {
        let picture = UIImageView()

        func viewForZooming(in _: UIScrollView) -> UIView? {
            picture
        }
    }
}

/// Cache prepared pixels for content owned by one authenticated connection.
actor PreviewImages {
    static let shared = PreviewImages()

    typealias MermaidLoader = @Sendable (VisualPreviewIdentity, EvClient) async throws -> PreviewPicture

    private struct Flight {
        let generation: UUID
        let work: Task<Void, Never>
        var readers: [UUID: CheckedContinuation<PreviewPicture, any Error>]
    }

    private let loadMermaid: MermaidLoader
    private var flights: [VisualPreviewIdentity: Flight] = [:]
    private let cache: NSCache<Key, PreviewPicture> = {
        let cache = NSCache<Key, PreviewPicture>()
        cache.totalCostLimit = 24 << 20
        cache.countLimit = 128
        return cache
    }()

    init(loadMermaid: @escaping MermaidLoader = PreviewImages.renderMermaid) {
        self.loadMermaid = loadMermaid
    }

    func image(_ identity: VisualPreviewIdentity, from client: EvClient) async throws -> PreviewPicture {
        try Task.checkCancellation()
        let key = Key(identity)
        if let picture = cache.object(forKey: key) {
            return picture
        }
        if case let .journal(locator) = identity.request {
            let png = try await client.visualPreview(locator)
            try Task.checkCancellation()
            let picture = try Self.decode(png)
            remember(picture, for: key)
            return picture
        }

        let reader = UUID()
        let picture: PreviewPicture = try await withTaskCancellationHandler {
            try await withCheckedThrowingContinuation { continuation in
                subscribe(identity, client: client, reader: reader, continuation: continuation)
            }
        } onCancel: {
            Task { await self.cancel(identity, reader: reader) }
        }
        try Task.checkCancellation()
        return picture
    }

    private func subscribe(
        _ identity: VisualPreviewIdentity, client: EvClient, reader: UUID,
        continuation: CheckedContinuation<PreviewPicture, any Error>
    ) {
        guard !Task.isCancelled else {
            continuation.resume(throwing: CancellationError())
            return
        }
        if flights[identity] != nil {
            flights[identity]?.readers[reader] = continuation
            return
        }
        let generation = UUID()
        let work = Task<Void, Never> {
            do {
                let picture = try await loadMermaid(identity, client)
                finish(identity, generation: generation, result: .success(picture))
            } catch {
                finish(identity, generation: generation, result: .failure(error))
            }
        }
        flights[identity] = Flight(generation: generation, work: work, readers: [reader: continuation])
    }

    private func finish(
        _ identity: VisualPreviewIdentity, generation: UUID, result: Result<PreviewPicture, any Error>
    ) {
        guard flights[identity]?.generation == generation, let flight = flights.removeValue(forKey: identity)
        else { return }
        if case let .success(picture) = result {
            remember(picture, for: Key(identity))
        }
        for reader in flight.readers.values {
            reader.resume(with: result)
        }
    }

    private func cancel(_ identity: VisualPreviewIdentity, reader: UUID) {
        guard let waiting = flights[identity]?.readers.removeValue(forKey: reader) else { return }
        if flights[identity]?.readers.isEmpty == true {
            flights.removeValue(forKey: identity)?.work.cancel()
        }
        waiting.resume(throwing: CancellationError())
    }

    /// Render one discussion preview at a time. The newest visible request
    /// gets the slot first, leaving the owner room for journal previews.
    @MainActor private static let mermaidSlot = TurnQueue()

    @MainActor private static func renderMermaid(
        _ identity: VisualPreviewIdentity, _ client: EvClient
    ) async throws -> PreviewPicture {
        guard case let .mermaid(source, size, theme) = identity.request else {
            throw CocoaError(.fileReadCorruptFile)
        }
        guard await mermaidSlot.turn() else { throw CancellationError() }
        defer { mermaidSlot.pass() }
        let png = try await client.mermaidPreview(source, size: size, theme: theme)
        return try await decodeMermaid(png)
    }

    @concurrent
    private nonisolated static func decodeMermaid(_ png: PreviewPNG) async throws -> PreviewPicture {
        try Task.checkCancellation()
        return try decode(png)
    }

    private func remember(_ picture: PreviewPicture, for key: Key) {
        cache.setObject(picture, forKey: key, cost: picture.image.bytesPerRow * picture.image.height)
    }

    #if DEBUG
        func subscriberCount(for identity: VisualPreviewIdentity) -> Int {
            flights[identity]?.readers.count ?? 0
        }

        func pendingWork(for identity: VisualPreviewIdentity) -> Task<Void, Never>? {
            flights[identity]?.work
        }
    #endif

    private nonisolated static func decode(_ png: PreviewPNG) throws -> PreviewPicture {
        guard let source = CGImageSourceCreateWithData(png.data as CFData, nil),
              let image = CGImageSourceCreateImageAtIndex(source, 0, [
                  kCGImageSourceShouldCacheImmediately: true,
              ] as CFDictionary), CGImageSourceGetStatusAtIndex(source, 0) == .statusComplete
        else { throw CocoaError(.fileReadCorruptFile) }
        return PreviewPicture(image)
    }

    private final class Key: NSObject {
        let identity: VisualPreviewIdentity

        init(_ identity: VisualPreviewIdentity) {
            self.identity = identity
        }

        override var hash: Int {
            identity.hashValue
        }

        override func isEqual(_ object: Any?) -> Bool {
            guard let other = object as? Key else { return false }
            return identity == other.identity
        }
    }
}
