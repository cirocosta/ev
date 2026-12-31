import EvKit
import Testing

/// "Send Answer" turns on by the same rule as the reply it sends: a note
/// of blanks and newlines answers nothing, so it can never send an empty
/// reply.
@Test func aNoteOfBlanksAndNewlinesAnswersNothing() {
    for blank in ["", " ", "\n", " \n\t\n "] {
        let reply = Reply(chosen: [], note: blank)
        #expect(reply.text == "")
        #expect(!reply.answers)
    }
    #expect(Reply(chosen: [], note: "\n keep it small \n") == Reply(text: "keep it small"))
    #expect(Reply(chosen: [], note: "\nyes\n").answers)
    #expect(Reply(chosen: [2, 0], note: "\n") == Reply(options: [0, 2]))
    #expect(Reply(chosen: [1], note: "").answers)
}
