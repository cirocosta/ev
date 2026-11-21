import EvKit
import SwiftUI

/// Where a server is and, off a tailnet, the token that admits us: a
/// plain form, as Settings asks for an account.
struct ConnectView: View {
    @Environment(AppModel.self) private var model
    @Environment(\.dismiss) private var dismiss
    /// Called once a server is added, as when this is a sheet.
    var added: (() -> Void)?

    @AppStorage("connect.lastURL") private var address = ""
    @State private var token = ""
    @State private var connecting = false
    @State private var error: String?
    @FocusState private var focus: Field?

    enum Field { case address, token }

    var body: some View {
        NavigationStack {
            Form {
                Section {
                    TextField("Address", text: $address, prompt: Text("mac.tailnet:7448"))
                        .keyboardType(.URL)
                        .textContentType(.URL)
                        .textInputAutocapitalization(.never)
                        .autocorrectionDisabled()
                        .focused($focus, equals: .address)
                        .submitLabel(.next)
                        .onSubmit { focus = .token }
                    SecureField("Token", text: $token, prompt: Text("Token (optional)"))
                        .textInputAutocapitalization(.never)
                        .autocorrectionDisabled()
                        .focused($focus, equals: .token)
                        .submitLabel(.go)
                        .onSubmit { Task { await connect() } }
                } footer: {
                    // tailscale first: it encrypts and needs no token, while a
                    // token over plain http is readable on the network.
                    Text("""
                    On your tailnet, the machine's address is enough. Elsewhere, run \
                    `ev serve --listen 0.0.0.0:7448` and paste the token from \
                    `~/.local/state/ev/server-token`; the connection is plain HTTP.
                    """)
                }
                if let error {
                    Section {
                        Text(error)
                            .foregroundStyle(Theme.failed)
                    }
                }
            }
            .scrollContentBackground(.hidden)
            .background(Theme.background)
            .navigationTitle(added == nil ? "Connect to ev" : "Add Machine")
            .toolbar {
                if added != nil {
                    ToolbarItem(placement: .cancellationAction) {
                        Button("Cancel") { dismiss() }
                    }
                }
                ToolbarItem(placement: .confirmationAction) {
                    if connecting {
                        ProgressView()
                    } else {
                        Button("Connect") { Task { await connect() } }
                            .disabled(address.trimmingCharacters(in: .whitespaces).isEmpty)
                    }
                }
            }
            .onAppear { focus = address.isEmpty ? .address : .token }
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
            error = "The server refused the token."
        } catch {
            self.error = error.localizedDescription
        }
    }
}
