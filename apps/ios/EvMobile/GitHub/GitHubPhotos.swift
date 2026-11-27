import EvKit
import ImageIO
import SwiftUI

extension GitHubMarkdown {
    private struct PhotosID: Hashable {
        let client: ObjectIdentifier?
        let page: URL?
        let target: GitHubImageSource
    }

    func photos<Content: View>(
        _ body: String, source: GitHubImageSource, expanded: [String] = [], excerpt: AttributedString? = nil, enabled: Bool = true, @ViewBuilder content: () -> Content
    ) -> some View {
        GitHubPhotos(source: body, expanded: expanded, excerpt: excerpt, enabled: enabled, target: source, context: self, content: content())
            .id(PhotosID(client: imagePreviews.map(ObjectIdentifier.init), page: page, target: source))
    }
}

struct GitHubPhotoRendering {
    let enabled: Bool
    let target: GitHubImageSource
    let retryIDs: Set<String>
    let pictures: [String: PreviewPicture]
    let retry: Date?
    let retryAction: () -> Void
    let open: (PreviewPicture) -> Void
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
            HStack {
                if let rendering, let picture = rendering.pictures[id] {
                    Button { rendering.open(picture) } label: {
                        HStack {
                            Text(label).lineLimit(1)
                            Spacer(minLength: 8)
                            Image(decorative: picture.image, scale: 1).resizable().scaledToFit()
                                .frame(width: 56, height: 36)
                        }
                        .contentShape(Rectangle())
                    }
                    .buttonStyle(.plain)
                    .accessibilityLabel(label)
                    .accessibilityHint("Opens the zoomable image")
                } else {
                    fallback(url, label: label).lineLimit(1)
                    Spacer(minLength: 8)
                    if let rendering, rendering.retryIDs.contains(id), let retry = rendering.retry {
                        TimelineView(.periodic(from: .now, by: 1)) { time in
                            Button(action: rendering.retryAction) { Image(systemName: "arrow.clockwise") }
                                .buttonStyle(.borderless)
                                .accessibilityLabel("Retry preview for \(label)")
                                .disabled(time.date < retry)
                        }
                        .frame(width: 44)
                    }
                }
            }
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
    let expanded: [String]
    let excerpt: AttributedString?
    let enabled: Bool
    let target: GitHubImageSource
    let context: GitHubMarkdown
    let content: Content
    @State private var pictures: [String: PreviewPicture] = [:]
    @State private var retry: Date?
    @State private var retried: Input?
    @State private var selected: PreviewPicture?

    @State private var selectors: [String] = []
    @State private var retryIDs: Set<String> = []
    @State private var preparedInput: Input?

    private struct Input: Equatable {
        let source: String
        let expanded: [String]
        let excerpt: AttributedString?
    }

    private struct Request: Equatable {
        let input: Input
        let retried: Bool
        let enabled: Bool
    }

    var body: some View {
        let input = Input(source: source, expanded: expanded, excerpt: excerpt)
        let current = enabled && preparedInput == input
        let didRetry = retried == input
        content
            .environment(\.githubPhotoRendering, GitHubPhotoRendering(
                enabled: enabled, target: target, retryIDs: current ? retryIDs : [], pictures: current ? pictures : [:],
                retry: current && !didRetry ? retry : nil, retryAction: { retried = input }, open: { selected = $0 }
            ))
        .task(id: Request(input: input, retried: didRetry, enabled: enabled)) {
            guard enabled, let client = context.imagePreviews else { return }
            let prepared: [String]
            if current {
                prepared = selectors
            } else if let excerpt {
                prepared = GitHubImagePart.selectors(in: GitHubImagePart.split(excerpt))
            } else {
                prepared = await MarkdownText.prepareImageSelectors([source] + expanded, gitHub: context)
            }
            guard !Task.isCancelled else { return }
            if !current {
                pictures = [:]
                selected = nil
            }
            preparedInput = input
            selectors = prepared
            pictures = pictures.filter { prepared.contains($0.key) }
            retry = nil
            retryIDs = []
            guard !prepared.isEmpty else { return }
            do {
                let result = try await client.githubImagePreviews(
                    context.repository, kind: context.kind, number: context.number,
                    source: target, assets: prepared
                )
                var decoded: [String: PreviewPicture] = [:]
                for entry in result.images {
                    try Task.checkCancellation()
                    guard let bytes = entry.data else { continue }
                    decoded[entry.id] = await Task.detached { Self.decode(bytes) }.value
                }
                try Task.checkCancellation()
                pictures = decoded
                retryIDs = Set(result.images.filter { $0.retryAfter != nil }.map(\.id))
                if let seconds = result.images.compactMap(\.retryAfter).max(), seconds <= 86_400 {
                    retry = .now.addingTimeInterval(Double(seconds))
                }
            } catch {
                guard !Task.isCancelled else { return }
                if let error = error as? EvError, error.status == 503 {
                    retryIDs = Set(prepared)
                    retry = .now
                }
            }
        }
        .fullScreenCover(isPresented: Binding(get: { current && selected != nil }, set: { if !$0 { selected = nil } })) {
            if let selected {
                ZoomPreview(image: selected.image)
                    .overlay(alignment: .topTrailing) {
                        Button("Done") { self.selected = nil }.padding()
                    }
            }
        }
        .onDisappear { pictures = [:]; selected = nil }
    }

    private nonisolated static func decode(_ bytes: Data) -> PreviewPicture? {
        guard bytes.count <= 8 << 20,
              let source = CGImageSourceCreateWithData(bytes as CFData, [kCGImageSourceShouldCache: false] as CFDictionary),
              CGImageSourceGetCount(source) == 1,
              let type = CGImageSourceGetType(source) as String?, ["public.png", "public.jpeg"].contains(type),
              let props = CGImageSourceCopyPropertiesAtIndex(source, 0, nil) as? [CFString: Any],
              let w = props[kCGImagePropertyPixelWidth] as? Int, let h = props[kCGImagePropertyPixelHeight] as? Int,
              (1...8192).contains(w), (1...8192).contains(h), w * h <= 24_000_000,
              let image = CGImageSourceCreateThumbnailAtIndex(source, 0, [
                  kCGImageSourceCreateThumbnailFromImageAlways: true,
                  kCGImageSourceCreateThumbnailWithTransform: true,
                  kCGImageSourceThumbnailMaxPixelSize: 1536,
                  kCGImageSourceShouldCacheImmediately: true,
              ] as CFDictionary), CGImageSourceGetStatus(source) == .statusComplete else { return nil }
        return PreviewPicture(image)
    }
}
