import EvKit
import SwiftUI

/// First launch: where the server is and the token that admits us.
struct ConnectView: View {
    @Environment(AppModel.self) private var model
    /// Called once a server is added, as when this is a sheet.
    var added: (() -> Void)?
    @AppStorage("connect.lastURL") private var address = "http://127.0.0.1:7448"
    @State private var token = ""
    @State private var connecting = false
    @State private var error: String?
    @FocusState private var focus: Field?

    enum Field { case address, token }

    var body: some View {
        NavigationStack {
            ScrollView {
                VStack(spacing: 28) {
                    header
                    VStack(spacing: 14) {
                        field("Server", systemImage: "server.rack") {
                            TextField("http://host:7448", text: $address)
                                .keyboardType(.URL)
                                .textContentType(.URL)
                                .textInputAutocapitalization(.never)
                                .autocorrectionDisabled()
                                .focused($focus, equals: .address)
                                .submitLabel(.next)
                                .onSubmit { focus = .token }
                        }
                        field("Token", systemImage: "key") {
                            SecureField("Not needed on your tailnet", text: $token)
                                .textInputAutocapitalization(.never)
                                .autocorrectionDisabled()
                                .focused($focus, equals: .token)
                                .submitLabel(.go)
                                .onSubmit { Task { await connect() } }
                        }
                    }
                    if let error {
                        Label(error, systemImage: "exclamationmark.triangle.fill")
                            .font(.callout)
                            .foregroundStyle(Theme.failed)
                            .frame(maxWidth: .infinity, alignment: .leading)
                            .transition(.move(edge: .top).combined(with: .opacity))
                    }
                    Button {
                        Task { await connect() }
                    } label: {
                        HStack {
                            if connecting {
                                ProgressView().tint(.white)
                            }
                            Text(connecting ? "Connecting" : "Connect")
                                .fontWeight(.semibold)
                        }
                        .frame(maxWidth: .infinity)
                        .padding(.vertical, 6)
                    }
                    .buttonStyle(.glassProminent)
                    .controlSize(.large)
                    .disabled(connecting || URL(string: address)?.host == nil)
                    help
                }
                .padding(24)
                .animation(.smooth, value: error)
            }
            .scrollDismissesKeyboard(.interactively)
            .background(Backdrop())
        }
    }

    private var header: some View {
        VStack(spacing: 12) {
            Image(systemName: "point.3.filled.connected.trianglepath.dotted")
                .font(.system(size: 52, weight: .medium))
                .foregroundStyle(.tint)
                .symbolEffect(.pulse, isActive: connecting)
                .padding(22)
                .glassEffect(.regular, in: .circle)
            Text("ev")
                .font(.system(size: 40, weight: .bold, design: .rounded))
            Text("Follow and steer your sessions from anywhere.")
                .font(.subheadline)
                .foregroundStyle(.secondary)
                .multilineTextAlignment(.center)
        }
        .padding(.top, 36)
    }

    private func field(_ title: String, systemImage: String, @ViewBuilder content: () -> some View) -> some View {
        HStack(spacing: 12) {
            Image(systemName: systemImage)
                .foregroundStyle(.secondary)
                .frame(width: 22)
            VStack(alignment: .leading, spacing: 2) {
                Text(title).font(.caption).foregroundStyle(.secondary)
                content()
            }
        }
        .padding(.horizontal, 16)
        .padding(.vertical, 12)
        .glassEffect(.regular, in: .rect(cornerRadius: 18))
    }

    private var help: some View {
        VStack(alignment: .leading, spacing: 8) {
            // tailscale first: it encrypts and needs no token, while the
            // token over plain http is readable on the network.
            Text("Over Tailscale")
                .font(.footnote.weight(.semibold))
            Text("Enter the machine's tailnet address, such as http://mac:7448. No token is needed.")
                .font(.footnote)
                .foregroundStyle(.secondary)
            Text("On a trusted network")
                .font(.footnote.weight(.semibold))
                .padding(.top, 4)
            Text("ev serve --listen 0.0.0.0:7448")
                .font(.footnote.monospaced())
                .textSelection(.enabled)
            Text("Paste the token from ~/.local/state/ev/server-token. The server speaks plain HTTP.")
                .font(.footnote)
                .foregroundStyle(.secondary)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(16)
        .background(.quaternary.opacity(0.5), in: .rect(cornerRadius: 16))
    }

    private func connect() async {
        var raw = address.trimmingCharacters(in: .whitespacesAndNewlines)
        if !raw.contains("://") {
            raw = "http://" + raw
        }
        guard let url = URL(string: raw), url.host != nil else {
            error = "That address is not a URL."
            return
        }
        connecting = true
        error = nil
        defer { connecting = false }
        do {
            try await model.add(url: url, token: token.trimmingCharacters(in: .whitespacesAndNewlines))
            address = raw
            added?()
        } catch let e as EvError where e.status == 401 {
            error = "The server refused the token."
        } catch {
            self.error = error.localizedDescription
        }
    }
}

/// A soft tinted backdrop that glass reads well against.
struct Backdrop: View {
    var body: some View {
        // paper with a breath of amber, as the logo's strata.
        LinearGradient(
            colors: [Color.accentColor.opacity(0.14), Theme.background, Theme.background],
            startPoint: .top,
            endPoint: .bottom
        )
        .ignoresSafeArea()
    }
}
