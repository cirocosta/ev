import SwiftUI

/// The saved machines whose credential the keychain could not read, as
/// on a device not unlocked since it started: named, with a retry, and
/// never shown as a machine with no token (#1904). A whole page when no
/// other machine is listed, a strip over the board when some are.
struct UnreadableCredentials: View {
    @Environment(AppModel.self) private var model
    var page = false

    var body: some View {
        if page {
            ContentUnavailableView {
                Label(title, systemImage: "key.slash")
            } description: {
                Text("\(hosts). Unlock the device, then try again.")
            } actions: {
                retry
            }
        } else {
            HStack(spacing: Space.block) {
                Image(systemName: "key.slash")
                    .foregroundStyle(Theme.waiting)
                    .accessibilityHidden(true)
                VStack(alignment: .leading, spacing: Space.hair) {
                    Text(title)
                        .font(.subheadline.weight(.semibold))
                    Text(hosts)
                        .font(.meta)
                        .foregroundStyle(Theme.inkDim)
                }
                Spacer(minLength: Space.close)
                retry
            }
            .padding(Space.block)
            .glassEffect(.regular, in: .rect(cornerRadius: Radius.panel))
            .padding(.horizontal, Space.card)
            .accessibilityElement(children: .combine)
        }
    }

    private var title: String {
        model.unreadable.count == 1
            ? "Couldn't Read This Machine's Credential"
            : "Couldn't Read \(model.unreadable.count) Machines' Credentials"
    }

    private var hosts: String {
        model.unreadable.map { $0.url.host() ?? $0.url.absoluteString }.formatted(.list(type: .and))
    }

    private var retry: some View {
        Button("Try Again") { Task { await model.retryCredentials() } }
            .accessibilityIdentifier("credential-retry")
    }
}
