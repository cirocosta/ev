#if DEBUG
    import SwiftUI

    /// The design's tokens: colours, type and spacing.
    struct GalleryTokens: View {
        @ScaledMetric(relativeTo: .caption2) private var swatchWidth = 72.0

        var body: some View {
            let colors: [(String, Color)] = [
                ("background", Theme.background), ("raised", Theme.raised), ("ink", Theme.ink),
                ("inkDim", Theme.inkDim), ("faint", Theme.faint), ("border", Theme.border), ("fill", Theme.fill),
                ("fillStrong", Theme.fillStrong), ("running", Theme.running), ("waiting", Theme.waiting),
                ("failed", Theme.failed), ("accent", .accentColor),
                ("planMode", Theme.planMode), ("goalMode", Theme.goalMode), ("onAccent", Theme.onAccent),
            ]
            VStack(alignment: .leading, spacing: Space.block) {
                LazyVGrid(
                    columns: [GridItem(.adaptive(minimum: swatchWidth), spacing: Space.close)],
                    spacing: Space.close
                ) {
                    ForEach(colors, id: \.0) { name, color in
                        VStack(spacing: Space.tight) {
                            RoundedRectangle(cornerRadius: Radius.card)
                                .fill(color)
                                .frame(height: 40)
                                .overlay(RoundedRectangle(cornerRadius: Radius.card).stroke(Theme.border))
                            Text(name).font(.caption2).foregroundStyle(Theme.inkDim)
                        }
                    }
                }
                VStack(alignment: .leading, spacing: Space.tight) {
                    Text("Document title").font(.detailTitle)
                    Text("Summary row title").font(.summaryTitle)
                    Text("Body prose and composer").font(.body)
                    Text("Preview and activity summary").font(.subheadline).foregroundStyle(Theme.inkDim)
                    Text("Metadata and timestamps").font(.footnote).foregroundStyle(Theme.inkDim)
                    Text("src/layout.swift").font(.footnote.monospaced())
                    Text("Status label").font(.caption.weight(.semibold)).foregroundStyle(Theme.inkDim)
                }
                .foregroundStyle(Theme.ink)
                HStack(alignment: .bottom, spacing: Space.close) {
                    ForEach([
                        ("hair", Space.hair),
                        ("tight", Space.tight),
                        ("item", Space.item),
                        ("close", Space.close),
                        ("block", Space.block),
                    ], id: \.0) { name, size in
                        VStack(spacing: Space.tight) {
                            Rectangle().fill(.tint).frame(width: size, height: 24)
                            Text(name).font(.caption2).foregroundStyle(Theme.inkDim)
                        }
                    }
                }
            }
        }
    }
#endif
