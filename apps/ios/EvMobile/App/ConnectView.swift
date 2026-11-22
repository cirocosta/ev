import EvKit
import SwiftUI

/// The first page of a new install, and the sheet that adds a machine:
/// one field for where the server is, and one button. Laid out as the
/// system's own welcome pages are: what this is, the one thing to enter,
/// the action full width at the bottom. The token, needed only off a
/// tailnet, waits under "More Options".
struct ConnectView: View {
    @Environment(AppModel.self) private var model
    @Environment(\.dismiss) private var dismiss
    /// Called once a server is added, as when this is a sheet.
    var added: (() -> Void)?

    @AppStorage("connect.lastURL") private var address = ""
    @State private var token = ""
    @State private var connecting = false
    @State private var error: String?
    @State private var more = false
    @FocusState private var focus: Field?

    enum Field { case address, token }

    var body: some View {
        NavigationStack {
            Form {
                if added == nil {
                    Section {
                        VStack(alignment: .leading, spacing: Space.close) {
                            Text("ev").font(.largeTitle.bold())
                            Text("Run coding sessions on your machines, and follow them from here.")
                                .font(.title3)
                                .foregroundStyle(Theme.inkDim)
                        }
                        .listRowInsets(EdgeInsets(top: Space.passage, leading: Space.tight, bottom: 0, trailing: 0))
                        .listRowBackground(Color.clear)
                    }
                }
                Section {
                    TextField("Address", text: $address, prompt: Text("mac.tailnet:7448"))
                        .keyboardType(.URL)
                        .textContentType(.URL)
                        .textInputAutocapitalization(.never)
                        .autocorrectionDisabled()
                        .focused($focus, equals: .address)
                        .submitLabel(.go)
                        .onSubmit { Task { await connect() } }
                        .accessibilityIdentifier("connect-address")
                } footer: {
                    // tailscale first: it encrypts and needs no token.
                    Text("The address of a machine that runs `ev serve`. On your tailnet, that is all it takes.")
                }
                .listRowBackground(Theme.raised)
                Section {
                    DisclosureGroup("More Options", isExpanded: $more) {
                        SecureField("Token", text: $token, prompt: Text("Token"))
                            .textInputAutocapitalization(.never)
                            .autocorrectionDisabled()
                            .focused($focus, equals: .token)
                            .submitLabel(.go)
                            .onSubmit { Task { await connect() } }
                    }
                } footer: {
                    if more {
                        // a token over plain http is readable on the network.
                        Text("""
                        Off a tailnet, run `ev serve --listen 0.0.0.0:7448` and paste the token from \
                        `~/.local/state/ev/server-token`. The connection is plain HTTP.
                        """)
                    }
                }
                .listRowBackground(Theme.raised)
                if let error {
                    Section {
                        Label(error, systemImage: "exclamationmark.triangle.fill")
                            .foregroundStyle(Theme.failed)
                            .listRowBackground(Color.clear)
                    }
                }
            }
            .paper()
            .navigationTitle(added == nil ? "" : "Add Machine")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                if added != nil {
                    ToolbarItem(placement: .cancellationAction) {
                        Button(role: .close) { dismiss() }
                    }
                }
            }
            .safeAreaInset(edge: .bottom, spacing: 0) {
                Button { Task { await connect() } } label: {
                    Group {
                        if connecting {
                            ProgressView().tint(Theme.onAccent)
                        } else {
                            Text("Connect").font(.body.weight(.semibold))
                        }
                    }
                    .frame(maxWidth: .infinity)
                    .padding(.vertical, Space.tight)
                }
                .buttonStyle(.glassProminent)
                .disabled(connecting || address.trimmingCharacters(in: .whitespaces).isEmpty)
                .padding(.horizontal, Space.card)
                .padding(.vertical, Space.close)
                .background(Theme.background)
            }
            .onAppear {
                // a refused token is the reason to show its field again.
                focus = .address
            }
            .animation(.snappy, value: more)
        }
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
            error = token.isEmpty ? "This server asks for a token." : "The server refused the token."
            more = true
            focus = .token
        } catch {
            self.error = error.localizedDescription
        }
    }
}
