@testable import EvAssistant
import EvKit
import SwiftUI
import Testing

@Test @MainActor func `inline prose measures the limit in bytes`() {
    let limit = String(repeating: "é", count: 16 * 1024)
    let view = Prose(block: .paragraph(limit), streaming: true)
    let marked = AttributedString("parsed")
    let at = view.styled(limit) { _ in marked }
    let over = view.styled(limit + "!") { _ in marked }
    #expect(at == Text(marked))
    #expect(over == Text(limit + "!"))
}

@Test @MainActor func `inline prose caches only settled text including decorated fallback`() throws {
    let text = "Try **this** in Fallback.swift:17 (\(UUID()))"
    let part = Prose(block: .paragraph(text), streaming: true)
    let complete = Prose(block: .paragraph(text))
    let parsed = try InlineMarkdown.parse(text, failurePolicy: .returnPartiallyParsedIfPossible)
    #expect(part.styled(text) == Text(SourceLinks.adding(to: parsed)))

    let literal = SourceLinks.adding(to: AttributedString(text))
    #expect(literal.runs.contains { $0.link != nil })
    let failed = complete.styled(text) { _ in throw CocoaError(.coderReadCorrupt) }
    #expect(failed == Text(literal))
    #expect(part.styled(text) == failed)
    #expect(complete.styled(text) == failed)
}
