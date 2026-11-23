import EvKit
import SwiftUI

#if targetEnvironment(macCatalyst)
    /// The Mac build, which is for measuring, has no camera to scan with.
    struct CodeScanner: View {
        let found: (Pairing) -> Void
        static let isAvailable = false

        init(found: @escaping (Pairing) -> Void, failed _: @escaping (String) -> Void = { _ in }) {
            self.found = found
        }

        var body: some View {
            EmptyView()
        }
    }
#else
    import VisionKit

    /// The camera, looking for a pairing code: the QR a server shows for
    /// `ev://connect…`. It hands on the first one it reads.
    struct CodeScanner: UIViewControllerRepresentable {
        let found: (Pairing) -> Void
        /// The camera could not start: said, not swallowed.
        var failed: (String) -> Void = { _ in }

        /// Whether this device can scan: it has a camera and may use it.
        @MainActor static var isAvailable: Bool {
            DataScannerViewController.isSupported && DataScannerViewController.isAvailable
        }

        func makeCoordinator() -> Coordinator {
            Coordinator(found: found)
        }

        func makeUIViewController(context: Context) -> DataScannerViewController {
            let scanner = DataScannerViewController(
                recognizedDataTypes: [.barcode(symbologies: [.qr])], isHighlightingEnabled: true
            )
            scanner.delegate = context.coordinator
            do {
                try scanner.startScanning()
            } catch {
                let failed = failed
                let reason = error.localizedDescription
                // not during the update that builds this view.
                Task { @MainActor in failed("The camera could not start: \(reason)") }
            }
            return scanner
        }

        func updateUIViewController(_: DataScannerViewController, context _: Context) {}

        @MainActor
        final class Coordinator: NSObject, DataScannerViewControllerDelegate {
            let found: (Pairing) -> Void
            private var done = false

            init(found: @escaping (Pairing) -> Void) {
                self.found = found
            }

            func dataScanner(
                _ scanner: DataScannerViewController,
                didAdd items: [RecognizedItem],
                allItems _: [RecognizedItem]
            ) {
                for case let .barcode(code) in items where !done {
                    // only a pairing code: any other QR in view is ignored.
                    if let text = code.payloadStringValue, let link = URL(string: text),
                       let pairing = Pairing(link: link)
                    {
                        done = true
                        scanner.stopScanning()
                        found(pairing)
                    }
                }
            }
        }
    }
#endif
