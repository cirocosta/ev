import SwiftUI
import UIKit

/// A selectable Markdown text block with a native edit-menu action.
struct PlanSelectableText: UIViewRepresentable {
    enum Style: Equatable {
        case heading(Int)
        case body
        case quote

        var font: UIFont.TextStyle {
            switch self {
            case .heading(1): .title2
            case .heading(2): .title3
            case .heading: .headline
            case .body, .quote: .body
            }
        }
    }

    let text: String
    let style: Style
    let comment: ((String) -> Void)?

    func makeCoordinator() -> Coordinator {
        Coordinator()
    }

    func makeUIView(context: Context) -> UITextView {
        let view = UITextView()
        view.backgroundColor = .clear
        view.tintColor = UIColor(Theme.planMode)
        view.isEditable = false
        view.isSelectable = true
        view.isScrollEnabled = false
        view.textContainerInset = .zero
        view.textContainer.lineFragmentPadding = 0
        view.delegate = context.coordinator
        let tap = UITapGestureRecognizer(target: context.coordinator, action: #selector(Coordinator.tap(_:)))
        tap.cancelsTouchesInView = false
        tap.delegate = context.coordinator
        view.addGestureRecognizer(tap)
        return view
    }

    func updateUIView(_ view: UITextView, context: Context) {
        let coordinator = context.coordinator
        coordinator.comment = comment
        let size = context.environment.dynamicTypeSize
        let scheme = context.environment.colorScheme
        guard coordinator.text != text || coordinator.size != size ||
            coordinator.scheme != scheme || coordinator.style != style else { return }
        (coordinator.text, coordinator.size, coordinator.scheme, coordinator.style) = (text, size, scheme, style)
        view.attributedText = attributed(compatibleWith: view.traitCollection)
    }

    func sizeThatFits(_ proposal: ProposedViewSize, uiView: UITextView, context _: Context) -> CGSize? {
        guard let width = proposal.width, width > 0 else { return nil }
        let size = uiView.sizeThatFits(CGSize(width: width, height: .greatestFiniteMagnitude))
        return CGSize(width: width, height: ceil(size.height))
    }

    static let language = NSAttributedString.Key(kCTLanguageAttributeName as String)

    func attributed(compatibleWith traits: UITraitCollection) -> NSAttributedString {
        let parsed = MarkdownText.styled(text)
        let result = NSMutableAttributedString(string: "")
        let base = UIFont.preferredFont(forTextStyle: style.font, compatibleWith: traits)
        let codeSize = UIFont.preferredFont(forTextStyle: .callout, compatibleWith: traits).pointSize
        let color = UIColor(style == .quote ? Theme.inkDim : Theme.ink)
        for run in parsed.runs {
            let intent = run.inlinePresentationIntent ?? []
            var emphasis = base.fontDescriptor.symbolicTraits
            if intent.contains(.stronglyEmphasized) || style.font == .title2 || style.font == .title3 {
                emphasis.insert(.traitBold)
            }
            if intent.contains(.emphasized) {
                emphasis.insert(.traitItalic)
            }
            let font = base.fontDescriptor.withSymbolicTraits(emphasis).map { UIFont(descriptor: $0, size: 0) } ?? base
            var attributes: [NSAttributedString.Key: Any] = [.font: font, .foregroundColor: color]
            if intent.contains(.code) {
                attributes[.font] = UIFont.monospacedSystemFont(ofSize: codeSize, weight: .regular)
                attributes[.backgroundColor] = UIColor(Theme.fill)
                // code is no language: typeset as English, a wrapped
                // `.unwrap()` read `.un-wrap()` in a real plan review.
                attributes[Self.language] = "zxx"
            }
            if intent.contains(.strikethrough) {
                attributes[.strikethroughStyle] = NSUnderlineStyle.single.rawValue
            }
            if let link = run.link {
                attributes[.link] = link
            }
            result.append(NSAttributedString(string: String(parsed[run.range].characters), attributes: attributes))
        }
        return result
    }

    final class Coordinator: NSObject, UITextViewDelegate, UIGestureRecognizerDelegate {
        var text: String?
        var size: DynamicTypeSize?
        var scheme: ColorScheme?
        var style: Style?
        var comment: ((String) -> Void)?

        func gestureRecognizer(
            _: UIGestureRecognizer, shouldRequireFailureOf other: UIGestureRecognizer
        ) -> Bool {
            (other as? UITapGestureRecognizer)?.numberOfTapsRequired ?? 1 > 1
        }

        func gestureRecognizer(
            _: UIGestureRecognizer, shouldRecognizeSimultaneouslyWith other: UIGestureRecognizer
        ) -> Bool {
            other is UITapGestureRecognizer
        }

        @objc func tap(_ gesture: UITapGestureRecognizer) {
            guard let comment, let view = gesture.view as? UITextView, view.selectedRange.length == 0,
                  let text = view.text, !text.isEmpty else { return }
            // UIKit still gets to follow links and select exact text.
            if let point = view.closestPosition(to: gesture.location(in: view)) {
                let offset = view.offset(from: view.beginningOfDocument, to: point)
                if offset < view.attributedText.length,
                   view.attributedText.attribute(.link, at: offset, effectiveRange: nil) != nil
                {
                    return
                }
            }
            comment(text)
        }

        func textView(
            _ textView: UITextView, editMenuForTextInRanges ranges: [NSValue], suggestedActions: [UIMenuElement]
        ) -> UIMenu? {
            guard comment != nil else { return nil }
            let text = textView.text ?? ""
            let excerpt = ranges.compactMap { value -> String? in
                guard let range = Range(value.rangeValue, in: text), !range.isEmpty else { return nil }
                return String(text[range])
            }.joined(separator: "\n")
            guard !excerpt.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else { return nil }
            let action = UIAction(title: "Comment", image: UIImage(systemName: "text.bubble")) { [weak self] _ in
                self?.comment?(excerpt)
            }
            return UIMenu(children: [action] + suggestedActions)
        }
    }
}
