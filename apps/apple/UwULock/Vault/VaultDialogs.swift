import SwiftUI
import UwUDesign

/// What the vault asks and says on top of any screen: the editor, the folder dialogs, deleting
/// for good, the toast (VaultScreen.tsx's modals, lib/toast.ts).
struct VaultDialogs: ViewModifier {
    @Binding var place: SidebarItem?
    @Environment(VaultModel.self) private var vault
    @State private var folderName = ""

    func body(content: Content) -> some View {
        @Bindable var vault = vault
        content
            .sheet(item: $vault.editor) { request in
                ItemEditorView(request: request)
            }
            .sheet(isPresented: $vault.showGenerator) {
                GeneratorSheet(onUse: nil)
            }
            .sheet(isPresented: $vault.showImport) {
                ImportFlowView()
            }
            .sheet(item: $vault.otpAccounts) { scan in
                OtpAccountsSheet(scan: scan)
            }
            #if os(iOS)
            .otpScanner(source: $vault.otpScan, onScan: { vault.scanned($0) }, onError: { vault.say($0, tone: .danger) })
            #endif
            .alert(
                vault.folderRequest?.folder == nil ? vt("Neuer Ordner") : vt("Ordner umbenennen"),
                isPresented: Binding(
                    get: { vault.folderRequest != nil },
                    set: { if !$0 { vault.folderRequest = nil } }),
                presenting: vault.folderRequest
            ) { request in
                TextField(vt("Name"), text: $folderName)
                Button(vt("Abbrechen"), role: .cancel) {}
                Button(request.folder == nil ? vt("Anlegen") : vt("Übernehmen")) {
                    vault.saveFolder(request.folder, name: folderName)
                }
                .disabled(folderName.trimmingCharacters(in: .whitespaces).isEmpty)
            }
            .onChange(of: vault.folderRequest) { _, request in
                folderName = request?.folder?.name ?? ""
            }
            .alert(
                vt("Ordner löschen?"),
                isPresented: Binding(
                    get: { vault.folderToDelete != nil },
                    set: { if !$0 { vault.folderToDelete = nil } }),
                presenting: vault.folderToDelete
            ) { folder in
                Button(vt("Löschen"), role: .destructive) {
                    vault.deleteFolder(folder, selection: $place)
                }
                Button(vt("Abbrechen"), role: .cancel) {}
            } message: { folder in
                Text(vt("„\(folder.name)“ verschwindet. Die Einträge darin bleiben – dann ohne Ordner."))
            }
            .alert(
                vt("Endgültig löschen?"),
                isPresented: Binding(
                    get: { vault.itemToDelete.map { vault.uwu.masked[$0.id] == nil } ?? false },
                    set: { if !$0 { vault.itemToDelete = nil } }),
                presenting: vault.itemToDelete
            ) { item in
                Button(vt("Endgültig löschen"), role: .destructive) {
                    vault.deleteForever(item, disableMasked: false)
                }
                Button(vt("Abbrechen"), role: .cancel) {}
            } message: { item in
                Text(deleteText(item))
            }
            // With a linked masked address: ItemDetail.tsx's ConfirmDelete, its switch on.
            .sheet(item: Binding(
                get: { vault.itemToDelete.flatMap { vault.uwu.masked[$0.id] == nil ? nil : $0 } },
                set: { if $0 == nil { vault.itemToDelete = nil } })
            ) { item in
                ConfirmDeleteSheet(item: item, email: vault.uwu.masked[item.id]?.email ?? "", text: deleteText(item))
            }
            .overlay(alignment: .bottom) { VaultToastView() }
            .sensoryFeedback(trigger: vault.toast) { _, toast in
                switch toast?.tone {
                case .success: .success
                case .danger: .error
                default: nil
                }
            }
    }
}

private func deleteText(_ item: ItemSummary) -> String {
    vt("„\(item.name)“ wird auf dem Server gelöscht. Das lässt sich nicht rückgängig machen – auch nicht im Web-Tresor.")
}

/// Deleting an item for good that has a masked address (ItemDetail.tsx's ConfirmDelete): the
/// switch turns the address off first, on by default.
private struct ConfirmDeleteSheet: View {
    let item: ItemSummary
    let email: String
    let text: String
    @Environment(VaultModel.self) private var vault
    @Environment(\.dismiss) private var dismiss
    @State private var disableMasked = true

    var body: some View {
        NavigationStack {
            Form {
                Section {
                    Text(text)
                    Toggle(vt("Die maskierte Adresse \(email) abschalten"), isOn: $disableMasked)
                }
            }
            .formStyle(.grouped)
            .navigationTitle(vt("Endgültig löschen?"))
            #if os(iOS)
            .navigationBarTitleDisplayMode(.inline)
            #endif
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button(vt("Abbrechen"), role: .cancel) { dismiss() }
                }
                ToolbarItem(placement: .destructiveAction) {
                    Button(vt("Endgültig löschen"), role: .destructive) {
                        vault.deleteForever(item, disableMasked: disableMasked)
                        dismiss()
                    }
                }
            }
        }
        #if os(iOS)
        .presentationDetents([.medium])
        #else
        .frame(width: 440, height: 260)
        #endif
    }
}

/// Google Authenticator's export: the accounts it holds, then a login for each.
private struct OtpAccountsSheet: View {
    let scan: OtpScan
    @Environment(VaultModel.self) private var vault
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        NavigationStack {
            Form {
                Section {
                    ForEach(Array(scan.accounts.enumerated()), id: \.offset) { _, account in
                        VStack(alignment: .leading, spacing: 2) {
                            Text(account.issuer.isEmpty ? vt("(ohne Namen)") : account.issuer)
                                .uwuFont(.body, weight: .medium)
                            if !account.account.isEmpty {
                                Text(account.account).uwuFont(.subheadline).foregroundStyle(.secondary)
                            }
                        }
                        .accessibilityElement(children: .combine)
                    }
                } footer: {
                    Text(scan.skipped > 0
                        ? VaultModel.skippedText(scan.skipped)
                        : vt("Je Konto wird ein Login mit Einmal-Code angelegt."))
                }
            }
            .formStyle(.grouped)
            .navigationTitle(vt("Konten übernehmen"))
            #if os(iOS)
            .navigationBarTitleDisplayMode(.inline)
            #endif
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button(vt("Abbrechen"), role: .cancel) { dismiss() }
                }
                ToolbarItem(placement: .confirmationAction) {
                    Button(vt("\(scan.accounts.count) Logins anlegen")) {
                        vault.addScanned(scan)
                        dismiss()
                    }
                }
            }
        }
    }
}

extension View {
    func vaultDialogs(place: Binding<SidebarItem?>) -> some View {
        modifier(VaultDialogs(place: place))
    }
}

/// The toast: comes up from below, goes after a few seconds (lib/toast.ts).
struct VaultToastView: View {
    @Environment(VaultModel.self) private var vault
    @Environment(\.uwuReduceMotion) private var reduceMotion

    var body: some View {
        ZStack {
            if let toast = vault.toast {
                Text(toast.text)
                    .uwuFont(.subheadline, weight: .medium)
                    .foregroundStyle(toast.tone == .danger ? Color.uwuDangerInk : Color.uwuInk)
                    .multilineTextAlignment(.center)
                    .padding(.horizontal, UwUSpacing.lg)
                    .padding(.vertical, UwUSpacing.sm)
                    .uwuGlass(in: Capsule())
                    .padding(.horizontal, UwUSpacing.lg)
                    .padding(.bottom, UwUSpacing.xxl * 2)
                    .transition(.move(edge: .bottom).combined(with: .opacity))
                    .id(toast.id)
                    .onTapGesture { vault.toast = nil }
                    .accessibilityAddTraits(.isStaticText)
                    .task(id: toast.id) {
                        AccessibilityNotification.Announcement(toast.text).post()
                        try? await Task.sleep(for: .seconds(toast.tone == .danger ? 5 : 3))
                        if !Task.isCancelled, vault.toast?.id == toast.id { vault.toast = nil }
                    }
            }
        }
        .uwuAnimation(value: vault.toast?.id)
        .allowsHitTesting(vault.toast != nil)
    }
}
