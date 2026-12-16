import PhotosUI
import SwiftUI

/// An image on the pasteboard, as its bytes.
struct PastedImage: Transferable {
    let data: Data
    static var transferRepresentation: some TransferRepresentation {
        DataRepresentation(importedContentType: .image) { PastedImage(data: $0) }
    }
}

/// Paste, from the edit menu or a hardware keyboard's command-V, hands
/// images to `perform`; text still pastes into the field.
struct PasteImages: ViewModifier {
    let perform: ([Data]) -> Void
    func body(content: Content) -> some View {
        if #available(iOS 27, *) {
            content.pasteDestination(for: PastedImage.self) { perform($0.map(\.data)) }
        } else {
            content
        }
    }
}

/// One image of the draft, with a way to take it out.
struct Thumbnail: View {
    let image: UIImage?
    var number: Int?
    var identifier: String?
    let remove: () -> Void

    var body: some View {
        Group {
            if let image {
                Image(uiImage: image).resizable().scaledToFill()
            } else if let number {
                Text(number, format: .number)
                    .font(.footnote.weight(.semibold).monospacedDigit())
                    .foregroundStyle(Theme.ink)
                    .lineLimit(1)
                    .minimumScaleFactor(0.5)
                    .padding(6)
                    .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .bottomLeading)
            } else {
                Image(systemName: "photo").foregroundStyle(Theme.inkDim)
            }
        }
        .frame(width: 52, height: 52)
        .background(Theme.fill)
        .clipShape(.rect(cornerRadius: Radius.card))
        .overlay(alignment: .topTrailing) {
            Button(action: remove) {
                // the reach grows into the image, not past the strip's
                // edge, where the scroll view would not pass a tap on.
                Label(number.map { "Remove photo \($0)" } ?? "Remove image", systemImage: "xmark.circle.fill")
                    .labelStyle(.iconOnly)
                    .hitTarget(.topTrailing)
            }
            .font(.body)
            .symbolRenderingMode(.palette)
            .foregroundStyle(.white, .black.opacity(0.6))
            .offset(x: 6, y: -6)
            .modifier(PhotoRemovalAccessibility(identifier: identifier, hasPreview: image != nil))
        }
    }
}

private struct PhotoRemovalAccessibility: ViewModifier {
    let identifier: String?
    let hasPreview: Bool

    func body(content: Content) -> some View {
        if let identifier {
            content
                .accessibilityIdentifier(identifier)
                .accessibilityValue(hasPreview ? "Preview available" : "Preview unavailable")
        } else {
            content
        }
    }
}
