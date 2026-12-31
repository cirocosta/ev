import EvKit
import Foundation
import Testing

@Test func inlineMarkdownPreservesFoundationRuns() throws {
    let growing = "**مرحبا** [café](#notes) and `👩🏽‍💻`"
    let fixtures = [
        "", "  a\t b  \n\n *cafe\u{301}*  ", "אבג **bold *nested*** and `a  b`",
        "[label](../guide) [anchor](#notes)", "未完 [link]( **open `code",
        String(repeating: "日本語 *café* ", count: 2048),
    ] + growing.indices.map { String(growing[...$0]) }
    let page = try #require(URL(string: "https://example.org/repo/issues/22"))
    for source in fixtures {
        let ordinary = AttributedString.MarkdownParsingOptions(interpretedSyntax: .inlineOnlyPreservingWhitespace)
        let partial = AttributedString.MarkdownParsingOptions(
            interpretedSyntax: .inlineOnlyPreservingWhitespace,
            failurePolicy: .returnPartiallyParsedIfPossible
        )
        let expected = try AttributedString(markdown: source, options: ordinary, baseURL: page)
        let actual = try InlineMarkdown.parse(source, baseURL: page)
        #expect(actual == expected)
        let mac = try InlineMarkdown.parse(source, failurePolicy: .returnPartiallyParsedIfPossible)
        let reference = try AttributedString(markdown: source, options: partial)
        #expect(mac == reference)
    }
}

@Test func inlineMarkdownCachesKeepRenderedValuesSeparate() throws {
    let prose = InlineMarkdown.Cache(costLimit: 1024)
    let question = InlineMarkdown.Cache(costLimit: 1024, countLimit: 4)
    let source = "**issue**"
    let key = source as NSString
    let marked = try InlineMarkdown.parse(source)
    prose.insert(marked, for: key, cost: source.utf8.count)
    #expect(question.value(for: key) == nil)
    question.insert(AttributedString(source), for: key, cost: source.utf8.count)
    #expect(question.value(for: key) == AttributedString(source))
    #expect(prose.value(for: key) == marked)
}
