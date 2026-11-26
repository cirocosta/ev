import EvKit
import ImageIO
import SwiftUI
import UIKit

/// The footprint does not depend on the image's aspect ratio, or on whether
/// the server can draw it. Lazy stack prefetch does not start a request.
struct VisualPreviewRow: View {
    let client: EvClient
    let session: String
    let sequence: UInt64
    let offset: Int
    let language: String
    let source: String
    var load: @Sendable (VisualPreviewLocator, EvClient) async throws -> CGImage = { locator, client in
        try await PreviewImages.shared.image(locator, from: client)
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
                if let image = current?.image {
                    Button { showingPreview = true } label: {
                        // the picture's own ground, carried to the edges of
                        // its place: a wide diagram or a tall one then sits
                        // in a card, not as a patch on the page.
                        Image(decorative: image, scale: 1)
                            .resizable()
                            .scaledToFit()
                            .padding(Space.close)
                            .frame(maxWidth: .infinity, maxHeight: .infinity)
                            .background(current?.ground.map { Color(cgColor: $0) } ?? Theme.fill)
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
                .font(.footnote)
                .padding(.vertical, 14)
                .padding(.trailing, Space.close)
                .contentShape(.rect)
                .padding(.vertical, -14)
        }
        .onScrollVisibilityChange(threshold: 0.01) { visible = $0 }
        .task(id: visible ? Request(identity: feed, attempt: attempt) : nil) {
            guard visible, current == nil else { return }
            do {
                let image = try await load(feed.locator, client)
                try Task.checkCancellation()
                result = VisualPreviewResult(identity: feed, image: image)
            } catch {
                guard !Task.isCancelled else { return }
                result = VisualPreviewResult(identity: feed, image: nil, again: .after(error))
            }
        }
        .sheet(isPresented: $showingSource) {
            FullText(title: language, text: source)
        }
        .onChange(of: feed) { showingPreview = false }
        .fullScreenCover(isPresented: $showingPreview) {
            if let image = current?.image {
                VisualPreviewDetail(
                    client: client, identity: identity(.detail), thumbnail: image,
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
        let locator = VisualPreviewLocator(
            session: session, sequence: sequence, offset: offset,
            size: size, theme: colorScheme == .dark ? .dark : .light
        )
        return VisualPreviewIdentity(client: client, locator: locator)
    }
}

/// A locator is only immutable within the connection that resolved it.
struct VisualPreviewIdentity: Hashable, Sendable {
    let scope: UUID
    let locator: VisualPreviewLocator

    init(client: EvClient, locator: VisualPreviewLocator) {
        scope = client.cacheScope
        self.locator = locator
    }
}

struct VisualPreviewResult: Sendable {
    let identity: VisualPreviewIdentity
    let image: CGImage?
    /// The color the picture is drawn on, read once from its corner; nil
    /// when the corner is clear.
    let ground: CGColor?
    var again: Again?

    init(identity: VisualPreviewIdentity, image: CGImage?, again: Again? = nil) {
        self.identity = identity
        self.image = image
        ground = image.flatMap(Self.ground)
        self.again = again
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
            ZoomPreview(image: detail?.matching(identity)?.image ?? thumbnail)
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
            let image = try? await PreviewImages.shared.image(identity.locator, from: client)
            if let image, !Task.isCancelled {
                detail = VisualPreviewResult(identity: identity, image: image)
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

/// ImageIO prepares pixels on this actor, never on the main actor. Cache
/// keys name immutable recorded content on one authenticated connection.
private actor PreviewImages {
    static let shared = PreviewImages()

    private let cache: NSCache<Key, CGImage> = {
        let cache = NSCache<Key, CGImage>()
        cache.totalCostLimit = 24 << 20
        cache.countLimit = 128
        return cache
    }()

    func image(_ locator: VisualPreviewLocator, from client: EvClient) async throws -> CGImage {
        let key = Key(VisualPreviewIdentity(client: client, locator: locator))
        if let image = cache.object(forKey: key) {
            return image
        }
        let png = try await client.visualPreview(locator)
        try Task.checkCancellation()
        guard let source = CGImageSourceCreateWithData(png.data as CFData, nil),
              let image = CGImageSourceCreateImageAtIndex(source, 0, [
                  kCGImageSourceShouldCacheImmediately: true,
              ] as CFDictionary), CGImageSourceGetStatusAtIndex(source, 0) == .statusComplete
        else { throw CocoaError(.fileReadCorruptFile) }
        cache.setObject(image, forKey: key, cost: image.bytesPerRow * image.height)
        return image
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
