#if DEBUG
    import EvKit
    import Foundation

    /// A room replayed from one that was recorded against a real server,
    /// with its timing: for looking at the room's motion where no one can
    /// speak to it, such as the simulator. `EV_ROOM_DEMO` turns it on.
    public enum RoomDemo {
        public static var isOn: Bool {
            ProcessInfo.processInfo.environment["EV_ROOM_DEMO"] != nil
        }

        struct Step {
            var at: Double
            var lines: [String]
            var speaking: Bool
        }

        /// A question that the voice hands to the session, as the server
        /// reported it: word by word, the person's line final only after
        /// the answer began.
        static let steps: [Step] = {
            var out = [Step(at: 0.9, lines: [], speaking: false)]
            let asked = "Please ask the coding session to list the files in its working directory"
            var time = 2.0
            var words = ""
            for word in asked.split(separator: " ") {
                words += (words.isEmpty ? "" : " ") + word
                out.append(Step(at: time, lines: ["t1 user:\(words)"], speaking: false))
                time += 0.28
            }
            let first = "Sure—checking with the coding session now."
            let second = "It looks like there are twelve files, mostly Swift sources and two test fixtures."
            for (id, said, pause) in [("t2", first, 0.9), ("t3", second, 4.5)] {
                time += pause
                let before = id == "t3" ? ["t2 assistant final: \(first)"] : []
                var spoken = ""
                for word in said.split(separator: " ") {
                    spoken += " " + word
                    out.append(Step(
                        at: time,
                        lines: ["t1 user final:\(asked)"] + before + ["\(id) assistant:\(spoken)"],
                        speaking: true
                    ))
                    time += 0.3
                }
                out.append(Step(
                    at: time + 1.5, lines: ["t1 user final:\(asked)"] + before + ["\(id) assistant final:\(spoken)"],
                    speaking: false
                ))
            }
            return out
        }()

        static func snapshot(_ step: Step, room: LiveRoom.Identity) -> LiveRoom.Snapshot? {
            let rows = step.lines.map { line -> [String: Any] in
                let head = line.prefix { $0 != ":" }.split(separator: " ")
                let text = String(line.drop { $0 != ":" }.dropFirst())
                return ["id": String(head[0]), "role": String(head[1]), "text": text, "final": head.count > 2]
            }
            let body: [String: Any] = [
                "room": room.room,
                "generation": room.generation,
                "state": "ready",
                "epoch": 1,
                "revision": 1,
                "transcripts": rows,
            ]
            guard let data = try? JSONSerialization.data(withJSONObject: body) else { return nil }
            return try? JSONDecoder().decode(LiveRoom.Snapshot.self, from: data)
        }
    }
#endif
