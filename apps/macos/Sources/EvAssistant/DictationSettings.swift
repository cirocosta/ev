@preconcurrency import ApplicationServices
import AVFoundation
import SwiftUI

struct DictationSettings: View {
    let dictation: DictateAnywhere
    @Environment(\.dismiss) private var dismiss
    @State private var requested = false

    var body: some View {
        VStack(alignment: .leading, spacing: 16) {
            HStack(spacing: 10) {
                Mark(size: 48)
                VStack(alignment: .leading, spacing: 2) {
                    Text("Dictate Anywhere").font(.title2.weight(.semibold))
                    Text("ev Assistant").foregroundStyle(.secondary)
                }
                Spacer()
                Toggle("Dictate Anywhere", isOn: Binding(get: { dictation.enabled }, set: dictation.enable))
                    .toggleStyle(.switch).labelsHidden()
            }
            Text("Hold the shortcut to speak in another app. Release to insert the text. Press Esc to cancel.")
                .fixedSize(horizontal: false, vertical: true)
            HStack {
                Text("Hold to dictate")
                Spacer()
                key("Left ⌥ Option")
                key("Space")
            }
            VStack(spacing: 0) {
                PermissionRow(
                    title: "Microphone", purpose: "Record while you hold the keys.", icon: "mic.fill", color: .red,
                    granted: dictation.microphone == .authorized, requestable: dictation.microphone == .notDetermined,
                ) {
                    Task {
                        _ = await Microphone.allow()
                        dictation.refresh()
                    }
                }
                Divider().padding(.leading, 52)
                PermissionRow(
                    title: "Accessibility", purpose: "Type into the focused text field.", icon: "accessibility",
                    color: .blue, granted: dictation.accessibility, requestable: !requested,
                ) {
                    requested = true
                    let options = [kAXTrustedCheckOptionPrompt.takeUnretainedValue() as String: true]
                    _ = AXIsProcessTrustedWithOptions(options as CFDictionary)
                }
            }
            .background(.quaternary.opacity(0.5), in: RoundedRectangle(cornerRadius: 13))
            .overlay(RoundedRectangle(cornerRadius: 13).strokeBorder(.separator, lineWidth: 0.5))
            Text("Audio goes through your local ev server to Codex. Dictation doesn’t send a chat message.")
                .font(.callout).foregroundStyle(.secondary)
                .fixedSize(horizontal: false, vertical: true)
            Divider()
            HStack {
                status.font(.callout).foregroundStyle(.secondary)
                Spacer()
                Button("Done") { dismiss() }.keyboardShortcut(.defaultAction)
            }
        }
        .padding(24)
        .frame(width: 452)
        .fixedSize(horizontal: false, vertical: true)
        .onAppear { dictation.refresh() }
        .onReceive(NotificationCenter.default.publisher(for: NSApplication.didBecomeActiveNotification)) { _ in
            if !dictation.enabled {
                dictation.refresh()
            }
        }
    }

    @ViewBuilder private var status: some View {
        if !dictation.enabled {
            Text("Off")
        } else if !dictation.permitted {
            Label("Permission needed", systemImage: "info.circle")
        } else if dictation.installed {
            Label("Ready to dictate", systemImage: "checkmark.circle")
        } else {
            Text("Shortcut unavailable.")
            Button("Try Again") { dictation.refresh() }
        }
    }

    private func key(_ label: String) -> some View {
        Text(label)
            .padding(.horizontal, 7).padding(.vertical, 3)
            .background(.background, in: RoundedRectangle(cornerRadius: 5))
            .overlay(RoundedRectangle(cornerRadius: 5).strokeBorder(.separator))
    }
}

private struct PermissionRow: View {
    let title: String
    let purpose: String
    let icon: String
    let color: Color
    let granted: Bool
    let requestable: Bool
    let request: () -> Void

    var body: some View {
        HStack(spacing: 10) {
            Image(systemName: icon).font(.system(size: 17))
                .foregroundStyle(.white).frame(width: 30, height: 30)
                .background(color.gradient, in: RoundedRectangle(cornerRadius: 8))
                .accessibilityHidden(true)
            VStack(alignment: .leading, spacing: 2) {
                Text(title).fontWeight(.medium)
                Text(purpose).font(.callout).foregroundStyle(.secondary)
            }
            Spacer()
            if granted {
                Label("Allowed", systemImage: "checkmark.circle").foregroundStyle(.green).font(.callout)
            } else if requestable {
                Button("Allow…", action: request)
                    .accessibilityLabel("Allow \(title)")
            } else {
                Button("Open Settings…") { openPrivacy(title) }
                    .accessibilityLabel("Open \(title) Settings")
            }
        }
        .padding(12)
    }

    private func openPrivacy(_ pane: String) {
        if let url = URL(string: "x-apple.systempreferences:com.apple.preference.security?Privacy_\(pane)") {
            NSWorkspace.shared.open(url)
        }
    }
}
