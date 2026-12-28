import AppKit
import Testing

/// SwiftUI may render selectable text with an NSTextField or with a
/// view exposing its selection through AppKit's accessibility API.
@MainActor struct SelectableText {
    let view: NSView
    let stringValue: String
    let isSelectable: Bool

    func select(_ word: String) throws -> @MainActor () throws -> Void {
        let range = (stringValue as NSString).range(of: word)
        try #require(range.location != NSNotFound)
        if let field = view as? NSTextField {
            field.selectText(nil)
            let editor = try #require(field.currentEditor())
            editor.selectedRange = range
            return {
                try #require(field.currentEditor() === editor)
                #expect(editor.selectedRange == range)
                #expect(editor.string == stringValue)
            }
        }
        view.setAccessibilitySelectedTextRange(range)
        return {
            #expect(view.accessibilitySelectedTextRange() == range)
            #expect(view.accessibilitySelectedText() == word)
        }
    }
}

@MainActor func selectableText(_ view: NSView, containing fragment: String? = nil) -> SelectableText? {
    if let field = view as? NSTextField, fragment.map(field.stringValue.contains) ?? true {
        return SelectableText(view: field, stringValue: field.stringValue, isSelectable: field.isSelectable)
    }
    if view.accessibilityRole() == .staticText,
       let text = view.accessibilityValue() as? String,
       fragment.map(text.contains) ?? true,
       view.accessibilitySelectedText() != nil,
       view.isAccessibilitySelectorAllowed(#selector(NSView.setAccessibilitySelectedTextRange(_:)))
    {
        return SelectableText(view: view, stringValue: text, isSelectable: true)
    }
    for subview in view.subviews {
        if let field = selectableText(subview, containing: fragment) {
            return field
        }
    }
    return nil
}
