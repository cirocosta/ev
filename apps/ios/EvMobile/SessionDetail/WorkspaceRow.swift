import EvKit
import ImageIO
import SwiftUI

@MainActor struct WorkspaceRow {
    let model: SessionModel
    let row: String

    struct TileID: Hashable {
        let owner: ObjectIdentifier
        let session, incarnation, root, row: String
        let destination: URL
    }

    func identity(_ url: URL) -> TileID? {
        guard let info = model.info, info.id == model.id, !info.incarnation.isEmpty,
              model.transcript.incarnation.isEmpty || model.transcript.incarnation == info.incarnation,
              WorkspaceMarkdownImage.path(for: url, root: info.cwd) != nil else { return nil }
        return TileID(
            owner: ObjectIdentifier(model.client),
            session: model.id,
            incarnation: info.incarnation,
            root: info.cwd,
            row: row,
            destination: url
        )
    }

    @ViewBuilder func prose(_ text: AttributedString) -> some View {
        if text.runs.contains(where: { $0.imageURL != nil }) {
            images(GitHubImagePart.split(text))
        } else {
            Text(text)
        }
    }

    func images(_ parts: [GitHubImagePart]) -> some View {
        VStack(alignment: .leading) {
            ForEach(Array(parts.enumerated()), id: \.offset) { _, part in
                switch part {
                case let .prose(words): Text(words)
                case let .image(url, alt):
                    let label = alt.isEmpty ? "Image" : alt
                    if let key = identity(url) {
                        WorkspaceTile(context: self, key: key, label: label).id(key)
                    } else {
                        Text("\(label) — image unavailable")
                    }
                }
            }
        }
    }
}

private struct WorkspaceTile: View {
    let context: WorkspaceRow
    let key: WorkspaceRow.TileID
    let label: String
    @State private var image: CGImage?
    @State private var visible = false
    @State private var failed = false
    private static let slot = TurnQueue()

    var body: some View {
        Group {
            if let image {
                Image(decorative: image, scale: 1).resizable().scaledToFit()
                    .frame(maxWidth: min(400, CGFloat(image.width)), maxHeight: 260)
                    .accessibilityElement().accessibilityLabel(label).accessibilityAddTraits(.isImage)
            } else {
                Text(failed ? "\(label) — image unavailable" : label)
            }
        }
        // The measured tile must not shrink out of the viewport when its pixels leave.
        .frame(maxWidth: 400, alignment: .leading)
        .frame(height: 160)
        .onScrollVisibilityChange(threshold: 0.01) { showing in
            visible = showing
            if !showing {
                image = nil
            }
        }
        .task(id: visible ? key : nil) {
            guard visible, await Self.slot.turn() else { return }
            defer { Self.slot.pass() }
            guard visible, context.identity(key.destination) == key else { return }
            let result = try? await Self.load(key, client: context.model.client)
            guard visible, !Task.isCancelled, context.identity(key.destination) == key else { return }
            image = result
            failed = result == nil
        }
    }

    @concurrent nonisolated static func load(_ key: WorkspaceRow.TileID, client: EvClient) async throws -> CGImage? {
        let png = try await client.workspacePNG(session: key.session, root: key.root, destination: key.destination)
        try Task.checkCancellation()
        guard let source = CGImageSourceCreateWithData(png.data as CFData, nil),
              let image = CGImageSourceCreateThumbnailAtIndex(source, 0, [
                  kCGImageSourceCreateThumbnailFromImageAlways: true, kCGImageSourceThumbnailMaxPixelSize: 1024,
                  kCGImageSourceShouldCacheImmediately: true,
              ] as CFDictionary), CGImageSourceGetStatusAtIndex(source, 0) == .statusComplete else { return nil }
        return image
    }
}
