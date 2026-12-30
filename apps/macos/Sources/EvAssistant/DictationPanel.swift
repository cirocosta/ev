import AppKit

struct DictationPlacement {
    let frame: CGRect
    let compact: Bool

    /// Accessibility uses the top left of the primary display. AppKit uses
    /// its bottom left, even when other screens extend above or below it.
    init(caret: CGRect?, height: CGFloat, displays: [CGRect], fallback: CGRect) {
        if let caret, caret.height > 0, caret.height.isFinite {
            let point = CGPoint(x: caret.minX, y: height - caret.midY)
            if let screen = displays.first(where: { $0.contains(point) }) {
                let room = screen.insetBy(dx: 8, dy: 8)
                let width = min(room.width, 354)
                let x = min(max(point.x - 10, room.minX), room.maxX - width)
                // At the end of a document AppKit can report an empty
                // range one line high. Keep that line clear as well.
                let bottom = caret.maxY + (caret.width == 0 ? caret.height : 0)
                let below = height - bottom - 8 - 44
                let y = below >= room.minY ? below : height - caret.minY + 8
                if width >= 180, y + 44 <= room.maxY {
                    frame = CGRect(x: x, y: y, width: width, height: 44)
                    compact = false
                    return
                }
            }
        }
        frame = CGRect(x: fallback.midX - 47, y: fallback.minY + 16, width: 94, height: 36)
        compact = true
    }
}

/// A borderless panel keeps the host editor active. Locate it once per hold
/// so that a longer preview cannot move it or cause the editor to reflow.
@MainActor
final class DictationPanel {
    private let panel = NSPanel(
        contentRect: .zero, styleMask: [.borderless, .nonactivatingPanel], backing: .buffered, defer: false,
    )
    private let meter = VoiceMeter.Meter()
    private let text = NSTextField(labelWithString: "")
    private let cursor = NSView()
    private let icon = NSImageView()
    private var dismissal: Task<Void, Never>?
    private var compact = false
    private let amber = NSColor(name: nil) { appearance in
        appearance.bestMatch(from: [.darkAqua, .aqua]) == .darkAqua
            ? NSColor(red: 1, green: 0.69, blue: 0.34, alpha: 1)
            : NSColor(red: 0.72, green: 0.35, blue: 0.09, alpha: 1)
    }

    init() {
        panel.isOpaque = false
        panel.backgroundColor = .clear
        panel.hasShadow = true
        panel.hidesOnDeactivate = false
        panel.ignoresMouseEvents = true
        panel.isReleasedWhenClosed = false
        panel.collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary, .transient, .ignoresCycle]
        panel.level = .floating
        panel.animationBehavior = .none
        let body = NSView()
        body.wantsLayer = true
        body.layer?.cornerCurve = .continuous
        body.layer?.borderWidth = 0.5
        panel.contentView = body
        body.addSubview(meter)
        body.addSubview(text)
        body.addSubview(cursor)
        body.addSubview(icon)
        cursor.wantsLayer = true
        text.font = .systemFont(ofSize: 14)
        text.maximumNumberOfLines = 1
        text.lineBreakMode = .byTruncatingHead
        text.isSelectable = false
        icon.image = NSImage(systemSymbolName: "info.circle", accessibilityDescription: nil)
        icon.contentTintColor = .secondaryLabelColor
    }

    func show(_ display: DictationHold.Display) {
        dismissal?.cancel()
        switch display {
        case let .preparing(caret):
            position(caret: caret)
            update("Getting ready…", meter: .connecting)
            panel.orderFrontRegardless()
        case let .listening(words):
            let preview = String(words.suffix(240)).replacingOccurrences(of: "\n", with: " ")
            update(preview.isEmpty ? "Listening…" : preview, meter: .input, preview: !preview.isEmpty)
        case .transcribing:
            update("Transcribing…", meter: .connecting)
        case let .ended(error):
            guard let error else { return hide() }
            if !panel.isVisible || compact {
                position(caret: nil, message: true)
            }
            update(error, meter: .paused)
            panel.orderFrontRegardless()
            dismissal = Task { [weak self] in
                do { try await Task.sleep(for: .seconds(3)) } catch { return }
                self?.hide()
            }
        }
    }

    func hide() {
        dismissal?.cancel()
        meter.configure(display: .paused, reduce: true)
        panel.orderOut(nil)
        text.stringValue = ""
    }

    private func position(caret: CGRect?, message: Bool = false) {
        let screens = NSScreen.screens
        guard let primary = screens.first else { return }
        let fallback = (NSScreen.main ?? primary).visibleFrame
        let placement = DictationPlacement(
            caret: caret, height: primary.frame.height, displays: screens.map(\.visibleFrame), fallback: fallback,
        )
        compact = placement.compact && !message
        let frame = message
            ? CGRect(x: fallback.midX - 177, y: fallback.minY + 16, width: 354, height: 44)
            : placement.frame
        panel.setFrame(frame, display: false)
        panel.contentView?.layer?.cornerRadius = compact ? 18 : 16
        panel.appearance = compact ? NSAppearance(named: .darkAqua) : nil
        panel.effectiveAppearance.performAsCurrentDrawingAppearance {
            panel.contentView?.layer?.backgroundColor = NSColor.controlBackgroundColor.cgColor
            panel.contentView?.layer?.borderColor = NSColor.separatorColor.cgColor
            cursor.layer?.backgroundColor = amber.cgColor
        }
        meter.inputTint = compact ? .white : amber
        meter.frame = compact ? CGRect(x: 17, y: 5, width: 60, height: 26) : CGRect(x: 14, y: 8, width: 32, height: 28)
        icon.frame = CGRect(x: 12, y: 12, width: 20, height: 20)
        text.isHidden = compact
        panel.invalidateShadow()
    }

    private func update(_ label: String, meter mode: VoiceMeter.Display, preview: Bool = false) {
        let problem = mode == .paused
        meter.isHidden = problem
        icon.isHidden = !problem
        meter.configure(display: mode, reduce: NSWorkspace.shared.accessibilityDisplayShouldReduceMotion)
        cursor.isHidden = !preview || compact
        guard !compact else { return }
        text.stringValue = label
        text.textColor = preview || problem ? .labelColor : .secondaryLabelColor
        text.maximumNumberOfLines = problem ? 2 : 1
        text.font = .systemFont(ofSize: problem ? 13 : 14)
        text.lineBreakMode = problem ? .byTruncatingTail : .byTruncatingHead
        let left: CGFloat = problem ? 38 : 54
        let width = panel.frame.width - left - 18
        let height = problem && text.intrinsicContentSize.width > width ? 34.0 : 20.0
        text.frame = CGRect(x: left, y: (44 - height) / 2, width: width, height: height)
        if preview {
            let end = min(width, ceil(text.intrinsicContentSize.width))
            cursor.frame = CGRect(x: left + end, y: 13, width: 1.5, height: 18)
        }
    }
}
