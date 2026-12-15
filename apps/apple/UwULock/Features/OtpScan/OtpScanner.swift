#if os(iOS)
import AVFoundation
import PhotosUI
import SwiftUI
import UwUDesign
import Vision
import VisionKit

/// Reads a 2FA QR code with the camera or from a picture in Photos and asks the core what it
/// holds (`scanOtp`). Setting `source` opens the camera's sheet or the photo picker. The QR
/// code's text holds the secret: it is only passed on, never logged or kept.
struct OtpScanner: ViewModifier {
    @Binding var source: OtpScanSource?
    let onScan: @MainActor (OtpScan) -> Void
    let onError: @MainActor (String) -> Void
    @Environment(VaultModel.self) private var vault
    @State private var photo: PhotosPickerItem?
    @State private var found: String?

    func body(content: Content) -> some View {
        content
            // The result waits for the sheet to be gone: it may open the next one (the editor).
            .sheet(
                isPresented: Binding(get: { source == .camera }, set: { if !$0 { source = nil } }),
                onDismiss: {
                    if let text = found {
                        found = nil
                        read(text)
                    }
                }
            ) {
                OtpCameraSheet { text in
                    found = text
                    source = nil
                }
            }
            .photosPicker(
                isPresented: Binding(get: { source == .photos }, set: { if !$0 { source = nil } }),
                selection: $photo, matching: .images)
            .onChange(of: photo) { _, item in
                guard let item else { return }
                photo = nil
                Task {
                    let payloads: [String]
                    do {
                        guard let data = try await item.loadTransferable(type: Data.self) else {
                            throw CoreFailure(kind: "failed", message: "")
                        }
                        payloads = try await Self.payloads(in: data)
                    } catch {
                        onError(vt("Das Bild ließ sich nicht lesen."))
                        return
                    }
                    guard let text = Self.pick(payloads) else {
                        onError(vt("In diesem Bild ist kein QR-Code für die Zwei-Faktor-Anmeldung."))
                        return
                    }
                    read(text)
                }
            }
    }

    private func read(_ text: String) {
        Task {
            do {
                onScan(try await vault.backend.scanOtp(text: text))
            } catch {
                let failure = Core.failure(error)
                onError(failure.kind == "not-otp" ? vt("Das ist kein QR-Code für die Zwei-Faktor-Anmeldung.") : failure.message)
            }
        }
    }

    /// The first code that is a 2FA key (`otpauth://` or Google Authenticator's export).
    nonisolated static func pick(_ payloads: [String]) -> String? {
        payloads.first { $0.lowercased().hasPrefix("otpauth") }
    }

    /// The QR codes' texts in a picture (PNG, JPEG, HEIC: what Image I/O reads).
    nonisolated static func payloads(in data: Data) async throws -> [String] {
        let request = VNDetectBarcodesRequest()
        request.symbologies = [.qr]
        try VNImageRequestHandler(data: data, options: [:]).perform([request])
        return (request.results ?? []).compactMap(\.payloadStringValue)
    }
}

extension View {
    func otpScanner(
        source: Binding<OtpScanSource?>,
        onScan: @escaping @MainActor (OtpScan) -> Void,
        onError: @escaping @MainActor (String) -> Void
    ) -> some View {
        modifier(OtpScanner(source: source, onScan: onScan, onError: onError))
    }
}

/// The two ways in, for a menu: "Kamera" and "Aus Fotos".
struct OtpScanButtons: View {
    let pick: (OtpScanSource) -> Void

    var body: some View {
        Button { pick(.camera) } label: { Label(vt("Kamera"), systemImage: "camera") }
        Button { pick(.photos) } label: { Label(vt("Aus Fotos"), uwuIcon: .image) }
    }
}

/// The camera, as a sheet: closes on the first 2FA code it sees.
private struct OtpCameraSheet: View {
    let onFound: @MainActor (String) -> Void
    @Environment(\.dismiss) private var dismiss
    /// nil until the camera permission is known.
    @State private var ready: Bool?

    var body: some View {
        NavigationStack {
            Group {
                switch ready {
                case true?:
                    OtpCameraView(onFound: onFound)
                        .ignoresSafeArea(edges: .bottom)
                        .overlay(alignment: .bottom) {
                            Text(vt("Richte die Kamera auf den QR-Code für die Zwei-Faktor-Anmeldung."))
                                .uwuFont(.subheadline, weight: .medium)
                                .multilineTextAlignment(.center)
                                .padding(.horizontal, UwUSpacing.lg)
                                .padding(.vertical, UwUSpacing.sm)
                                .uwuGlass(in: Capsule())
                                .padding(UwUSpacing.lg)
                        }
                case false?:
                    ContentUnavailableView {
                        Label(vt("Kamera nicht verfügbar"), systemImage: "camera")
                    } description: {
                        Text(DataScannerViewController.isSupported
                            ? vt("UwULock darf die Kamera nicht nutzen. Erlaube es in den Einstellungen, oder nimm ein Bild aus Fotos.")
                            : vt("Die Kamera kann hier keine QR-Codes lesen. Nimm stattdessen ein Bild aus Fotos."))
                    }
                case nil:
                    ProgressView()
                }
            }
            .navigationTitle(vt("QR-Code scannen"))
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button(vt("Abbrechen")) { dismiss() }
                }
            }
        }
        .task {
            // Asks once; isAvailable stays false until the permission is given.
            _ = await AVCaptureDevice.requestAccess(for: .video)
            ready = DataScannerViewController.isSupported && DataScannerViewController.isAvailable
        }
    }
}

private struct OtpCameraView: UIViewControllerRepresentable {
    let onFound: @MainActor (String) -> Void

    func makeUIViewController(context: Context) -> DataScannerViewController {
        let scanner = DataScannerViewController(
            recognizedDataTypes: [.barcode(symbologies: [.qr])], isHighlightingEnabled: true)
        scanner.delegate = context.coordinator
        return scanner
    }

    func updateUIViewController(_ scanner: DataScannerViewController, context: Context) {
        context.coordinator.onFound = onFound
        if !scanner.isScanning { try? scanner.startScanning() }
    }

    static func dismantleUIViewController(_ scanner: DataScannerViewController, coordinator: Coordinator) {
        scanner.stopScanning()
    }

    func makeCoordinator() -> Coordinator { Coordinator(onFound: onFound) }

    @MainActor
    final class Coordinator: NSObject, DataScannerViewControllerDelegate {
        var onFound: @MainActor (String) -> Void
        private var done = false

        init(onFound: @escaping @MainActor (String) -> Void) {
            self.onFound = onFound
        }

        func dataScanner(
            _ dataScanner: DataScannerViewController, didAdd addedItems: [RecognizedItem],
            allItems: [RecognizedItem]
        ) {
            let texts = addedItems.compactMap { item -> String? in
                guard case .barcode(let code) = item else { return nil }
                return code.payloadStringValue
            }
            guard !done, let text = OtpScanner.pick(texts) else { return }
            done = true
            onFound(text)
        }
    }
}
#endif
