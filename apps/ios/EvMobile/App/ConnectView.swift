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
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    /// Called once a server is added, as when this is a sheet.
    var added: (() -> Void)?

    /// What is typed. It starts empty: a machine to add is another one
    /// than the last, and what was typed and failed is not worth keeping.
    @State private var address = ""
    @State private var token = ""
    @State private var connecting = false
    @State private var error: String?
    @State private var more = false
    @State private var scanning = false
    /// Looks for machines by itself while the page is open.
    @State private var finder = MachineFinder()
    /// The page says it is looking for a while, then leaves it: machines
    /// are still found after, but a promise that long is not kept up.
    @State private var looking = true
    /// The fields were filled from a pairing code.
    @State private var paired = false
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
                found
                Section {
                    TextField("Name or address", text: $address, prompt: Text("xps"))
                        .keyboardType(.URL)
                        .textContentType(.URL)
                        .textInputAutocapitalization(.never)
                        .autocorrectionDisabled()
                        .focused($focus, equals: .address)
                        .submitLabel(.go)
                        .onSubmit { Task { await connect() } }
                        .accessibilityIdentifier("connect-address")
                    // the easy way: the machine shows a code, the phone
                    // reads it, and nothing is typed.
                    if CodeScanner.isAvailable {
                        Button("Scan a Pairing Code", systemImage: "qrcode.viewfinder") { scanning = true }
                    }
                } footer: {
                    // tailscale first: it encrypts and needs no token.
                    Text(paired
                        ? "Filled in from a pairing code. Connect to add this machine."
                        : "On your tailnet, the machine's name is all it takes. "
                        + "Elsewhere, type its address, or run ev pair there and scan the code.")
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
                .background { Theme.background.ignoresSafeArea() }
            }
            .onAppear {
                // a refused token is the reason to show its field again.
                focus = .address
                finder.known = Set(model.clients.map(\.endpoint.baseURL))
                finder.start()
            }
            .onDisappear { finder.stop() }
            .background {
                // read by tests: whether the phone lets the page look.
                Color.clear
                    .accessibilityElement()
                    .accessibilityIdentifier("finder-status")
                    .accessibilityValue(finder.status)
            }
            .task {
                try? await Task.sleep(for: .seconds(12))
                withAnimation(Motion.toggle(reduceMotion)) { looking = false }
            }
            .animation(Motion.arrive(reduceMotion), value: finder.offers)
            .animation(.snappy, value: more)
            // an offer from a link or a scan fills the fields; the person
            // still taps Connect.
            .task(id: model.pairing) {
                if let pairing = model.pairing {
                    take(pairing)
                    model.pairing = nil
                }
            }
            .sheet(isPresented: $scanning) {
                CodeScanner(found: { pairing in
                    scanning = false
                    take(pairing)
                    // scanning the code was the person's act: it connects
                    // without a second tap. a link from outside the app
                    // only fills the fields.
                    Task { await connect() }
                }, failed: { reason in
                    scanning = false
                    error = reason
                })
                .ignoresSafeArea()
                // a way out that is not a swipe: the camera fills the sheet.
                .overlay(alignment: .topLeading) {
                    Button(role: .close) { scanning = false }
                        .buttonStyle(.glass)
                        .padding(Space.card)
                }
                .presentationDetents([.medium, .large])
            }
        }
    }

    /// The machines that turned up by themselves: one tap adds one. Until
    /// one does, a quiet line says the page is looking, so the field under
    /// it is plainly the other way in, not the only one.
    private var found: some View {
        Section {
            if finder.offers.isEmpty, looking {
                Label("Looking for your machines", systemImage: "dot.radiowaves.left.and.right")
                    .font(.aside)
                    .foregroundStyle(Theme.inkDim)
                    .shimmering()
                    .listRowBackground(Color.clear)
            }
            ForEach(finder.offers) { offer in
                Button { Task { await add(offer) } } label: {
                    HStack(spacing: Space.block) {
                        Image(systemName: offer.place == .tailnet ? "network" : "wifi")
                            .foregroundStyle(.tint)
                        VStack(alignment: .leading, spacing: Space.hair) {
                            Text(offer.name).foregroundStyle(Theme.ink)
                            Text(offer.place == .tailnet ? "On your tailnet" : "On this network")
                                .font(.footnote)
                                .foregroundStyle(Theme.inkDim)
                        }
                        Spacer(minLength: 0)
                        Text(offer.wantsToken ? "Needs Token" : "Add")
                            .font(.subheadline.weight(.semibold))
                            .foregroundStyle(offer.wantsToken ? AnyShapeStyle(Theme.inkDim) : AnyShapeStyle(.tint))
                    }
                }
                .disabled(connecting)
                .listRowBackground(Theme.raised)
                .transition(.opacity.combined(with: .move(edge: .top)))
                .accessibilityIdentifier("offer-\(offer.name)")
            }
        }
    }

    /// Adds a machine that was found. One that asks for nothing is added
    /// at once; one that asks for a token is put in the field, with the
    /// token's field open under it.
    private func add(_ offer: MachineFinder.Offer) async {
        address = offer.url.absoluteString
        guard !offer.wantsToken else {
            more = true
            focus = .token
            return
        }
        await connect()
    }

    private func take(_ pairing: Pairing) {
        address = pairing.url.absoluteString
        token = pairing.token
        paired = true
        error = nil
    }

    private func connect() async {
        // a name alone, such as a machine of the tailnet, is searched
        // for on the ports a server takes there.
        let candidates = Address.candidates(address)
        guard !candidates.isEmpty else {
            error = "That is not a machine's name or address."
            return
        }
        connecting = true
        error = nil
        defer { connecting = false }
        do {
            let url = try await model.add(
                candidates: candidates, token: token.trimmingCharacters(in: .whitespacesAndNewlines)
            )
            address = url.absoluteString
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
