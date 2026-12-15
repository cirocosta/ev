#if DEBUG
    import EvKit
    import SwiftUI

    struct PlanReviewGallery: View {
        let client: EvClient
        @State private var reviewing = false

        var body: some View {
            Button("Review Plan") { reviewing = true }
                .sheet(isPresented: $reviewing) {
                    PlanSheet(
                        model: Self.readyPlan(client: client), presented: "gallery-plan",
                        loadDraft: Self.longPlan
                    )
                }
        }

        @MainActor private static func readyPlan(client: EvClient) -> SessionModel {
            let model = SessionModel(client: client, id: "gallery-plan", info: nil, submit: { _ in })
            model.supportsSessionInputs = true
            let records = [
                #"{"seq":1,"type":"session","session":{"id":"gallery-plan","cwd":"/gallery","incarnation":"fixture"}}"#,
                #"{"seq":2,"type":"planning","planning":{"enabled":true}}"#,
                #"{"seq":3,"type":"message","message":{"role":"assistant","text":"","tool_calls":"#
                    + #"[{"id":"present","name":"present_plan","arguments":{}}]}}"#,
                #"{"seq":4,"type":"message","message":{"role":"tool","tool_call_id":"present","text":"Plan ready","#
                    + #""facts":{"proposal":{"version":"gallery-plan"}}}}"#,
                #"{"type":"live","live":{"text":"","controller":""}}"#,
            ]
            for line in records {
                guard let event = try? JSONDecoder().decode(Event.self, from: Data(line.utf8)) else {
                    fatalError("a gallery plan event that does not decode")
                }
                model.receive(.event(event))
            }
            return model
        }

        private static func longPlan() throws -> FileContent {
            let rows = (1 ... 180).map { "## Step \($0)\n\nCheck the result and record the evidence for step \($0)." }
            let checklist = (1 ... 32).map { "- Check case \($0)." }.joined(separator: "\n")
            // inline code that wraps, which must not take a hyphen.
            let code = "1. In `next_remote_request`, call `stream.set_nonblocking(false).unwrap()` "
                + "immediately after obtaining the accepted stream and before `request`."
            let content = (["# Release plan", "**Café**", code, checklist] + rows + ["## Ready to release"])
                .joined(separator: "\n\n")
            let data = try JSONSerialization.data(withJSONObject: [
                "path": "plan.md", "version": "gallery-plan", "content": content,
            ])
            return try JSONDecoder().decode(FileContent.self, from: data)
        }
    }
#endif
