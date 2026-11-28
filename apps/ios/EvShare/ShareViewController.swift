import EvKit
import UIKit
import UniformTypeIdentifiers

/// ev in the share sheet (#1777): the pictures shared go to the app's
/// New Session page, attached to a draft the person reviews. Nothing is
/// sent from here.
final class ShareViewController: UIViewController {
    private let status = UILabel()

    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = .systemBackground
        status.text = "Opening ev…"
        status.font = .preferredFont(forTextStyle: .headline)
        status.textAlignment = .center
        status.numberOfLines = 0
        status.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(status)
        NSLayoutConstraint.activate([
            status.centerXAnchor.constraint(equalTo: view.centerXAnchor),
            status.centerYAnchor.constraint(equalTo: view.centerYAnchor),
            status.leadingAnchor.constraint(greaterThanOrEqualTo: view.layoutMarginsGuide.leadingAnchor),
        ])
        Task { await hand() }
    }

    /// Writes the shared images to the inbox, opens the app on it, and
    /// lets the share sheet go.
    private func hand() async {
        let providers = (extensionContext?.inputItems as? [NSExtensionItem] ?? [])
            .flatMap { $0.attachments ?? [] }
            .filter { $0.hasItemConformingToTypeIdentifier(UTType.image.identifier) }
        var images: [Data] = []
        for provider in providers.prefix(8) {
            if let data = await Self.load(provider) {
                images.append(data)
            }
        }
        guard !images.isEmpty, let inbox = ShareInbox() else {
            return finish("ev could not read these pictures.")
        }
        do {
            try inbox.deliver(images)
        } catch {
            return finish("ev could not keep these pictures: \(error.localizedDescription)")
        }
        // the app takes them whenever New Session next appears, so a
        // failed open loses nothing.
        if openApp(ShareInbox.link) {
            extensionContext?.completeRequest(returningItems: nil)
        } else {
            finish("Open ev to start a session with them.")
        }
    }

    /// Says what happened, then closes the sheet.
    private func finish(_ message: String) {
        status.text = message
        Task {
            try? await Task.sleep(for: .seconds(2))
            extensionContext?.completeRequest(returningItems: nil)
        }
    }

    private static func load(_ provider: NSItemProvider) async -> Data? {
        await withCheckedContinuation { done in
            _ = provider.loadDataRepresentation(for: .image) { data, _ in done.resume(returning: data) }
        }
    }

    /// An extension may not call `UIApplication.open`; the application
    /// is still in the responder chain, and answers the same message.
    private func openApp(_ url: URL) -> Bool {
        let selector = NSSelectorFromString("openURL:options:completionHandler:")
        var responder: UIResponder? = self
        while let current = responder {
            if let app = current as? UIApplication, app.responds(to: selector) {
                typealias Open = @convention(c) (
                    AnyObject, Selector, URL, [UIApplication.OpenExternalURLOptionsKey: Any], ((Bool) -> Void)?
                ) -> Void
                unsafeBitCast(app.method(for: selector), to: Open.self)(app, selector, url, [:], nil)
                return true
            }
            responder = current.next
        }
        return false
    }
}
