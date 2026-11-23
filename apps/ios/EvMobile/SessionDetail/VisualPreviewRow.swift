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

    @Environment(\.colorScheme) private var colorScheme
    @State private var visible = false
    @State private var result: PreviewResult?
    @State private var showingPreview = false
    @State private var showingSource = false

    var body: some View {
        let feed = locator(.feed)
        let current = result?.locator == feed ? result : nil
        VStack(alignment: .leading, spacing: Space.close) {
            Group {
                if let image = current?.image {
                    Button { showingPreview = true } label: {
                        Image(decorative: image, scale: 1)
                            .resizable()
                            .scaledToFit()
                            .frame(maxWidth: .infinity, maxHeight: .infinity)
                            .contentShape(.rect)
                    }
                    .buttonStyle(.plain)
                    .accessibilityLabel("Open \(language) preview")
                } else if current != nil {
                    CodeBlock(language: language, code: source, compact: true)
                } else {
                    Label("\(language) preview", systemImage: "photo")
                        .foregroundStyle(Theme.inkDim)
                        .frame(maxWidth: .infinity, maxHeight: .infinity)
                        .background(Theme.fill, in: .rect(cornerRadius: Radius.card))
                }
            }
            .frame(height: 180, alignment: .top)
            .clipped()
            Button("View Source") { showingSource = true }
                .font(.footnote)
        }
        .onScrollVisibilityChange(threshold: 0.01) { visible = $0 }
        .task(id: visible ? feed : nil) {
            guard visible, current?.image == nil else { return }
            do {
                let image = try await PreviewImages.shared.image(feed, from: client)
                try Task.checkCancellation()
                result = PreviewResult(locator: feed, image: image)
            } catch {
                guard !Task.isCancelled else { return }
                result = PreviewResult(locator: feed, image: nil)
            }
        }
        .sheet(isPresented: $showingSource) {
            FullText(title: language, text: source)
        }
        .fullScreenCover(isPresented: $showingPreview) {
            if let image = current?.image {
                VisualPreviewDetail(
                    client: client, locator: locator(.detail), thumbnail: image,
                    language: language, source: source
                )
            }
        }
    }

    private func locator(_ size: VisualPreviewLocator.Size) -> VisualPreviewLocator {
        VisualPreviewLocator(
            session: session, sequence: sequence, offset: offset,
            size: size, theme: colorScheme == .dark ? .dark : .light
        )
    }

    private struct PreviewResult {
        let locator: VisualPreviewLocator
        let image: CGImage?
    }
}

private struct VisualPreviewDetail: View {
    let client: EvClient
    let locator: VisualPreviewLocator
    let thumbnail: CGImage
    let language: String
    let source: String

    @Environment(\.dismiss) private var dismiss
    @State private var detail: CGImage?
    @State private var showingSource = false

    var body: some View {
        NavigationStack {
            ZoomPreview(image: detail ?? thumbnail)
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
        .task(id: locator) {
            // A failed or slow detail request does not replace the thumbnail.
            if let image = try? await PreviewImages.shared.image(locator, from: client), !Task.isCancelled {
                detail = image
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

    func makeCoordinator() -> Coordinator { Coordinator() }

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

    func updateUIView(_ scroll: UIScrollView, context: Context) {
        let picture = context.coordinator.picture
        if picture.image?.cgImage !== image {
            picture.image = UIImage(cgImage: image)
        }
    }

    final class Coordinator: NSObject, UIScrollViewDelegate {
        let picture = UIImageView()

        func viewForZooming(in scrollView: UIScrollView) -> UIView? { picture }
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
        let key = Key(scope: client.cacheScope, locator: locator)
        if let image = cache.object(forKey: key) { return image }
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
        let scope: UUID
        let locator: VisualPreviewLocator

        init(scope: UUID, locator: VisualPreviewLocator) {
            self.scope = scope
            self.locator = locator
        }

        override var hash: Int {
            var hasher = Hasher()
            hasher.combine(scope)
            hasher.combine(locator)
            return hasher.finalize()
        }

        override func isEqual(_ object: Any?) -> Bool {
            guard let other = object as? Key else { return false }
            return scope == other.scope && locator == other.locator
        }
    }
}
