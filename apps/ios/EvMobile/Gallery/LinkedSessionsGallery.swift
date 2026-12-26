#if DEBUG
    import EvKit
    import SwiftUI

    /// Exercises the actual Session Details sheet with no server or model
    /// access. The two read seams answer only this fixture's known IDs.
    struct LinkedSessionsGallery: View {
        private static let parent = String(format: "%032x", 9)
        private static let life = String(format: "%032x", 10)
        private static let lineage = String(format: "%032x", 11)

        @State private var model = makeModel()
        @State private var showing = false
        @State private var opened = ""

        private static func decode(_ json: String) -> Event {
            try! JSONDecoder().decode(Event.self, from: Data(json.utf8))
        }

        private static func makeModel() -> SessionModel {
            let model = SessionModel(
                client: EvClient(endpoint: Endpoint(baseURL: URL(string: "http://gallery.test:7448")!, token: "")),
                id: parent, info: nil, submit: { _ in }
            )
            model.receive(.named(lineage))
            model
                .receive(
                    .event(
                        decode(
                            #"{"seq":1,"type":"session","session":{"id":"\#(parent)","incarnation":"\#(life)","cwd":"/fixture"}}"#
                        )
                    )
                )
            let tasks = ["Verify the Desk PR", "Check replay behavior", "Unreachable worker", "Finished review"]
            for (index, task) in tasks.enumerated() {
                let child = String(format: "%032x", index + 1)
                let machine = index == 2 ? "remote-machine" : ""
                let status = index == 3 ? "done" : "running"
                model
                    .receive(
                        .event(
                            decode(
                                #"{"seq":\#(index + 2),"type":"delegation","delegation":{"action":"start","child":"\#(child)","call":"call-\#(index + 1)","machine":"\#(machine)","task":"\#(task)","status":"\#(status)"}}"#
                            )
                        )
                    )
            }
            model.receive(.event(decode(#"{"type":"live","live":{"status":{},"controller":""}}"#)))
            return model
        }

        var body: some View {
            VStack {
                Button("Open Session Details") { showing = true }
                Text(opened)
            }
            .sheet(isPresented: $showing) {
                SessionSheet(
                    model: model,
                    linkedObserve: { request in
                        let rows = request.children.map { id -> [String: String] in
                            let suffix = id.suffix(1)
                            return [
                                "session": id,
                                "status": suffix == "1" ? "observed_running" : suffix == "2" ? "waiting_question" :
                                    "unknown",
                            ]
                        }
                        let data = try JSONSerialization.data(withJSONObject: [
                            "parent": request.parent, "incarnation": request.incarnation,
                            "lineage": request.lineage, "children": rows,
                        ] as [String: Any])
                        return try JSONDecoder().decode(LinkedStatusResponse.self, from: data)
                    },
                    linkedVerify: { id in
                        let suffix = id.suffix(1)
                        guard suffix == "2" else { throw EvError(
                            status: 404,
                            code: "missing",
                            message: "Fixture unavailable"
                        ) }
                        return try JSONDecoder().decode(
                            SessionInfo.self,
                            from: Data(
                                #"{"id":"\#(id)","incarnation":"\#(Self.life)","parent":{"session":"\#(Self.parent)","call":"call-2","machine":""}}"#
                                    .utf8
                            )
                        )
                    }
                )
                .environment(\.openSession) { ref in
                    opened = "Opened child \(ref.id.suffix(1))"
                }
                .safeAreaInset(edge: .bottom) {
                    // The interaction fixture has a transition control; keep
                    // visual captures of the actual sheet free of that overlay.
                    if ProcessInfo.processInfo.environment["EV_GALLERY_APPEARANCE"] == nil {
                        Button("Finish running child") {
                            let child = String(format: "%032x", 1)
                            model
                                .receive(.event(Self
                                        .decode(
                                            #"{"seq":6,"type":"delegation","delegation":{"action":"update","child":"\#(child)","status":"done"}}"#
                                        )))
                        }
                        .padding()
                    }
                }
            }
        }
    }
#endif
