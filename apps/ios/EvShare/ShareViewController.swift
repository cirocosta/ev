import EvKit
import Synchronization
import UIKit
import UniformTypeIdentifiers

/// ev in the share sheet (#1777): the pictures shared are saved for the
/// app, which offers them in an unsent New Session draft the next time
/// it is opened. A share extension cannot open its app, so this says
/// where they went. Nothing is sent from here.
final class ShareViewController: UIViewController {
    private let status = UILabel()
    private let done = UIButton(configuration: .borderedProminent())

    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = .systemBackground
        status.text = "Saving…"
        status.font = .preferredFont(forTextStyle: .headline)
        status.adjustsFontForContentSizeCategory = true
        status.textAlignment = .center
        status.numberOfLines = 0
        done.configuration?.title = "Done"
        done.isHidden = true
        let finish = UIAction { [weak self] _ in self?.extensionContext?.completeRequest(returningItems: nil) }
        done.addAction(finish, for: .primaryActionTriggered)
        let stack = UIStackView(arrangedSubviews: [status, done])
        stack.axis = .vertical
        stack.spacing = 20
        stack.alignment = .center
        stack.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(stack)
        NSLayoutConstraint.activate([
            stack.centerYAnchor.constraint(equalTo: view.centerYAnchor),
            stack.leadingAnchor.constraint(equalTo: view.layoutMarginsGuide.leadingAnchor),
            stack.trailingAnchor.constraint(equalTo: view.layoutMarginsGuide.trailingAnchor),
        ])
        Task { await save() }
    }

    /// Stages the shared pictures one file at a time, off the main actor,
    /// and publishes them as one share.
    private func save() async {
        let providers = (extensionContext?.inputItems as? [NSExtensionItem] ?? [])
            .flatMap { $0.attachments ?? [] }
            .filter { $0.hasItemConformingToTypeIdentifier(UTType.image.identifier) }
        guard let inbox = ShareInbox(), let staging = try? inbox.stage() else {
            return show("ev could not save these pictures.")
        }
        let share = SharedStaging(staging)
        var omitted = 0
        for provider in providers {
            let added = await Self.stage(provider, into: share)
            omitted += added ? 0 : 1
        }
        let saved = share.lock.withLock { $0.count }
        do {
            try share.lock.withLock { try $0.publish() }
        } catch {
            share.lock.withLock { $0.discard() }
            return show("ev could not save these pictures.")
        }
        show(Self.summary(saved: saved, omitted: omitted))
    }

    /// One picture, copied while the provider's file is still there.
    private static func stage(_ provider: NSItemProvider, into share: SharedStaging) async -> Bool {
        await withCheckedContinuation { finished in
            _ = provider.loadFileRepresentation(for: .image, openInPlace: false) { url, _, _ in
                // the file goes when this returns, so it is copied here,
                // on the provider's queue rather than the main actor.
                guard let url else { return finished.resume(returning: false) }
                let added = share.lock.withLock { staging in
                    do throws(ShareInbox.Staging.Omission) {
                        try staging.add(fileAt: url)
                        return true
                    } catch {
                        return false
                    }
                }
                finished.resume(returning: added)
            }
        }
    }

    /// What the person is told, including any picture left out.
    static func summary(saved: Int, omitted: Int) -> String {
        guard saved > 0 else {
            return omitted == 1 ? "ev could not save this picture." : "ev could not save these pictures."
        }
        let pictures = saved == 1 ? "the picture" : "\(saved) pictures"
        var text = "Saved \(pictures) to ev. Open ev to review and start a session."
        if omitted > 0 {
            let left = omitted == 1 ? "1 picture was" : "\(omitted) pictures were"
            text += "\n\n\(left) left out: too large or unreadable."
        }
        return text
    }

    private func show(_ message: String) {
        status.text = message
        done.isHidden = false
    }
}

/// The share being staged, reached from each provider's queue in turn.
final class SharedStaging: Sendable {
    let lock: Mutex<ShareInbox.Staging>

    init(_ staging: ShareInbox.Staging) {
        lock = Mutex(staging)
    }
}
