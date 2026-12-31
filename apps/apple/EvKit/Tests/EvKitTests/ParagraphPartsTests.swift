import EvKit
import Foundation
import Testing

@Test func paragraphPartsPreserveLinksAcrossCuts() throws {
    let link = try #require(URL(string: "https://example.org/guide"))
    var text = AttributedString(String(repeating: "cafe\u{301} 東京 👩🏽‍💻 שלום ", count: 60))
    text.link = link
    text.inlinePresentationIntent = .code
    let parts = ParagraphParts.of(text, limit: 80)
    #expect(parts.count > 1)
    for part in parts {
        #expect(!part.characters.isEmpty)
        #expect(part.link == link)
        #expect(part.inlinePresentationIntent?.contains(.code) == true)
    }
    let joined = parts.reduce(into: AttributedString()) { $0.append($1) }
    #expect(joined == text)
}

@Test func paragraphPartsCountGraphemesAndKeepShortTails() {
    let word = AttributedString(String(repeating: "👩🏽‍💻", count: 65))
    let parts = ParagraphParts.of(word, limit: 16)
    #expect(parts.map(\.characters.count) == [32, 33])
    #expect(parts.reduce(into: AttributedString()) { $0.append($1) } == word)
}

@Test func paragraphPartsGiveLineBreaksExtraWeight() {
    let lines = AttributedString("x\ny\n")
    #expect(ParagraphParts.weight(of: lines) == 2 + 2 * ParagraphParts.lineBreak)
    #expect(ParagraphParts.of(lines + lines, limit: 80) == [lines, lines])
}

@Test func paragraphPartsHandleEmptyTextAndExtremeLimits() {
    #expect(ParagraphParts.of(AttributedString(), limit: 80).isEmpty)
    let text = AttributedString("\nx")
    #expect(ParagraphParts.of(text, limit: 0) == [AttributedString("\n"), AttributedString("x")])
    #expect(ParagraphParts.of(text, limit: .max) == [text])
}
