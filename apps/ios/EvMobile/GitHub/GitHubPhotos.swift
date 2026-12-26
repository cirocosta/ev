import EvKit
import ImageIO
import SwiftUI

extension GitHubMarkdown {
    private struct PhotosID: Hashable {
        let client: ObjectIdentifier?
        let page: URL?
        let target: GitHubImageSource
    }

    func photos(
        _ body: String, source: GitHubImageSource, revision: String? = nil, expanded: [String] = [],
        excerpt: AttributedString? = nil, enabled: Bool = true, @ViewBuilder content: () -> some View
    ) -> some View {
        GitHubPhotos(
            source: body,
            revision: revision,
            expanded: expanded,
            excerpt: excerpt,
            enabled: enabled,
            target: source,
            context: self,
            content: content()
        )
        .id(PhotosID(client: imagePreviews.map(ObjectIdentifier.init), page: page, target: source))
    }
}

struct GitHubPhotoRendering {
    let enabled: Bool
    let target: GitHubImageSource
    let input: PhotoInput?
    var revision: String? {
        input?.revision
    }
}

extension EnvironmentValues {
    @Entry var githubPhotoRendering: GitHubPhotoRendering? = nil
}

struct GitHubPhotoProse: View {
    let text: AttributedString
    @Environment(\.githubPhotoRendering) private var rendering
    @ScaledMetric(relativeTo: .body) private var rowHeight = 48.0

    var body: some View {
        if text.runs.contains(where: { $0.imageURL != nil }) {
            VStack(alignment: .leading, spacing: Space.hair) {
                ForEach(Array(GitHubImagePart.split(text).enumerated()), id: \.offset) { _, part in
                    switch part {
                    case let .prose(prose): Text(prose)
                    case let .image(url, alt): photo(url, label: alt.isEmpty ? "GitHub image" : alt)
                    }
                }
            }
        } else {
            Text(text)
        }
    }

    @ViewBuilder private func photo(_ url: URL, label: String) -> some View {
        if let id = GitHubImageAsset.id(for: url) {
            GitHubPhotoTile(url: url, label: label, asset: id, input: rendering?.input)
                .frame(height: rowHeight)
        } else {
            fallback(url, label: label)
        }
    }

    @ViewBuilder private func fallback(_ url: URL, label: String) -> some View {
        if GitHubMarkdown.isWebURL(url) {
            Link("Open \(label) on GitHub", destination: url)
        } else {
            Text(label)
        }
    }
}

struct GitHubPhotos<Content: View>: View {
    let source: String
    let revision: String?
    let expanded: [String]
    let excerpt: AttributedString?
    let enabled: Bool
    let target: GitHubImageSource
    let context: GitHubMarkdown
    let content: Content
    var body: some View {
        content.environment(\.githubPhotoRendering, GitHubPhotoRendering(
            enabled: enabled, target: target,
            input: enabled ? PhotoInput(context: context, target: target, revision: revision) : nil
        ))
    }
}

private struct TileKey: Hashable, Sendable {
    let owner: UUID
    let proof: GitHubImageProof
    let repository: GitHub.Repository
    let kind: GitHub.Kind
    let number: Int
    let target: GitHubImageSource
    let asset: String
}

struct PhotoInput {
    let context: GitHubMarkdown
    let target: GitHubImageSource
    let revision: String?

    fileprivate func key(_ asset: String) -> TileKey? {
        guard let client = context.imagePreviews, let generation = context.imageViewer, let revision else { return nil }
        return TileKey(
            owner: client.cacheScope,
            proof: .init(revision: revision, generation: generation),
            repository: context.repository,
            kind: context.kind,
            number: context.number,
            target: target,
            asset: asset
        )
    }
}

private struct GitHubPhotoTile: View {
    let url: URL
    let label: String
    let asset: String
    let input: PhotoInput?
    @State private var visible = false
    @State private var result: (TileKey, PreviewPicture)?
    @State private var selected = false
    @State private var temporary: (TileKey, Date)?
    @State private var retried: TileKey?
    @State private var finishedRetry: TileKey?

    private struct Attempt: Equatable {
        let key: TileKey
        let retried: Bool
    }

    var body: some View {
        let key = input?.key(asset)
        let picture = result.flatMap { $0.0 == key ? $0.1 : nil }
        let attempt = key.map { Attempt(key: $0, retried: retried == $0) }
        HStack(spacing: 8) {
            if let picture {
                Button { selected = true } label: {
                    HStack {
                        Text(label).lineLimit(1)
                        Spacer(minLength: 8)
                        Image(decorative: picture.image, scale: 1).resizable().scaledToFit().frame(
                            width: 56,
                            height: 36
                        )
                    }
                    .frame(maxHeight: .infinity).contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .accessibilityHint("Opens the zoomable image")
            } else {
                Link(destination: url) {
                    HStack {
                        Text("Open \(label) on GitHub").lineLimit(1)
                        Spacer(minLength: 8)
                        Image(systemName: "arrow.up.right.square").accessibilityHidden(true)
                    }
                    .frame(maxHeight: .infinity).contentShape(Rectangle())
                }
                if let temporary, temporary.0 == key, retried != key {
                    TimelineView(.periodic(from: .now, by: 1)) { clock in
                        Button { retried = temporary.0 } label: { Image(systemName: "arrow.clockwise") }
                            .buttonStyle(.borderless)
                            .accessibilityLabel("Retry preview for \(label)")
                            .disabled(clock.date < temporary.1)
                            .frame(width: 44)
                    }
                }
            }
        }
        .onScrollVisibilityChange(threshold: 0.01) { visible = $0 }
        .task(id: visible ? attempt : nil) {
            guard visible, let key, let client = input?.context.imagePreviews, picture == nil else { return }
            if finishedRetry == key || (temporary?.0 == key && retried != key) {
                return
            }
            temporary = nil
            let outcome = await TileFlights.shared.load(key, client: client)
            guard !Task.isCancelled else { return }
            switch outcome {
            case let .ready(picture): result = (key, picture)
            case let .temporary(seconds):
                if retried == key {
                    finishedRetry = key
                }
                if retried != key, let date = GitHubImageBatch.retryDate(after: seconds, now: .now) {
                    temporary = (key, date)
                }
            case .unavailable:
                if retried == key {
                    finishedRetry = key
                }
            }
        }
        .onChange(of: key) { _, _ in
            result = nil; selected = false; temporary = nil; retried = nil; finishedRetry = nil
        }
        .onChange(of: visible) { _, visible in
            if !visible, !selected {
                result = nil
            }
        }
        .fullScreenCover(isPresented: $selected) {
            if let picture {
                ZoomPreview(image: picture.image)
                    .safeAreaInset(edge: .bottom, spacing: 0) {
                        ViewThatFits(in: .horizontal) {
                            HStack(spacing: 16) { zoomActions }
                                .fixedSize(horizontal: true, vertical: false)
                            VStack(spacing: 4) { zoomActions }
                        }
                        .padding(.horizontal, 16)
                        .frame(maxWidth: .infinity)
                        .background(.regularMaterial)
                    }
            }
        }
    }

    @ViewBuilder private var zoomActions: some View {
        Link(destination: url) {
            Label("Open on GitHub", systemImage: "arrow.up.right.square")
                .frame(minWidth: 44, minHeight: 44)
                .contentShape(Rectangle())
        }
        .accessibilityLabel("Open \(label) on GitHub")
        Button {
            selected = false
        } label: {
            Text("Done")
                .frame(minWidth: 44, minHeight: 44)
                .contentShape(Rectangle())
        }
    }
}

private enum TileOutcome: Sendable {
    case ready(PreviewPicture)
    case temporary(UInt64)
    case unavailable
}

private actor TileFlights {
    static let shared = TileFlights()

    private struct Flight {
        let id: UUID
        let task: Task<TileOutcome, Never>
        var readers: Set<UUID>
    }

    private var flights: [TileKey: Flight] = [:]

    func load(_ key: TileKey, client: EvClient) async -> TileOutcome {
        guard !Task.isCancelled else { return .unavailable }
        let reader = UUID()
        let flight: Flight
        if var existing = flights[key] {
            existing.readers.insert(reader)
            flight = existing
        } else {
            guard flights.count < 8 else { return .temporary(0) }
            flight = Flight(id: UUID(), task: Task {
                do {
                    let batch = try await client.githubImagePreviews(
                        key.repository, kind: key.kind, number: key.number, source: key.target, assets: [key.asset],
                        proof: key.proof
                    )
                    guard !Task.isCancelled, batch.matches(key.proof),
                          let entry = batch.images.first(where: { $0.id == key.asset }) else { return .unavailable }
                    if let seconds = entry.retryAfter {
                        return .temporary(seconds)
                    }
                    guard let bytes = entry.data, let picture = Self.decode(bytes) else { return .unavailable }
                    return .ready(picture)
                } catch let error as EvError where error.status == 503 {
                    return .temporary(0)
                } catch {
                    return .unavailable
                }
            }, readers: [reader])
        }
        flights[key] = flight
        return await withTaskCancellationHandler {
            let result = await flight.task.value
            release(key, flight: flight.id, reader: reader)
            return Task.isCancelled ? .unavailable : result
        } onCancel: {
            Task { await self.release(key, flight: flight.id, reader: reader) }
        }
    }

    private func release(_ key: TileKey, flight id: UUID, reader: UUID) {
        guard var flight = flights[key], flight.id == id else { return }
        flight.readers.remove(reader)
        if flight.readers.isEmpty {
            flights.removeValue(forKey: key)
            flight.task.cancel()
        } else {
            flights[key] = flight
        }
    }

    private nonisolated static func decode(_ bytes: Data) -> PreviewPicture? {
        guard bytes.count <= 8 << 20,
              let source = CGImageSourceCreateWithData(
                  bytes as CFData,
                  [kCGImageSourceShouldCache: false] as CFDictionary
              ),
              CGImageSourceGetCount(source) == 1,
              let type = CGImageSourceGetType(source) as String?, ["public.png", "public.jpeg"].contains(type),
              let props = CGImageSourceCopyPropertiesAtIndex(source, 0, nil) as? [CFString: Any],
              let w = props[kCGImagePropertyPixelWidth] as? Int, let h = props[kCGImagePropertyPixelHeight] as? Int,
              (1 ... 8192).contains(w), (1 ... 8192).contains(h), w * h <= 24_000_000,
              let image = CGImageSourceCreateThumbnailAtIndex(source, 0, [
                  kCGImageSourceCreateThumbnailFromImageAlways: true,
                  kCGImageSourceCreateThumbnailWithTransform: true,
                  kCGImageSourceThumbnailMaxPixelSize: 1536,
                  kCGImageSourceShouldCacheImmediately: true,
              ] as CFDictionary), CGImageSourceGetStatus(source) == .statusComplete else { return nil }
        return PreviewPicture(image)
    }
}
