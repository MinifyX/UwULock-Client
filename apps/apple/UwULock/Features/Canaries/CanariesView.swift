import SwiftUI
import UwUDesign

/// Canaries (Köder-Einträge): a bait link or a bait login the server watches. Each is also an
/// item in the vault that is never filled in; when someone uses it, the server raises a security
/// notice. Listed, copied, made and deleted here (modelled on MaskedAddressesView).
struct CanariesView: View {
    @Environment(AppModel.self) private var model
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @State private var store = UwuStore.shared

    @State private var canaries: [Canary]?
    @State private var limit: Int?
    @State private var showingHits: Canary?
    @State private var error: String?
    @State private var busy = false
    @State private var selection: Canary.ID?
    @State private var creating = false
    @State private var deleting: Canary?

    private var available: Bool { store.status.has(.honeypot) }
    private var full: Bool {
        guard let limit, let canaries else { return false }
        return canaries.count >= limit
    }

    private var selected: Canary? {
        guard let selection else { return nil }
        return canaries?.first { $0.id == selection }
    }

    var body: some View {
        content
            .navigationTitle(Text(features: "Köder-Einträge"))
            .toolbar { toolbar }
            .task {
                UwuStore.shared.attach(model.core)
                await load()
            }
            .onChange(of: store.suiteChanges) { Task { await load() } }
            .onChange(of: store.statusChanges) { Task { await load() } }
            .onChange(of: available) { Task { await load() } }
            .sheet(isPresented: $creating) {
                CanaryNewSheet { kind, name, username in
                    try await create(kind: kind, name: name, username: username)
                }
            }
            .sheet(item: $showingHits) { canary in
                CanaryHitsSheet(canary: canary)
            }
            .alert(
                Text(features: "Köder löschen?"),
                isPresented: Binding(get: { deleting != nil }, set: { if !$0 { deleting = nil } }),
                presenting: deleting
            ) { canary in
                Button(role: .destructive) {
                    remove(canary)
                } label: {
                    Text(features: "Löschen")
                }
                Button(role: .cancel) {} label: { Text(features: "Abbrechen") }
            } message: { canary in
                Text(features: "\(CanaryRow.bait(canary)) wird nicht mehr überwacht. Der Eintrag dazu kommt in den Papierkorb.")
            }
            .featureToasts()
    }

    // MARK: Content

    @ViewBuilder
    private var content: some View {
        if !available {
            FeatureEmptyState(
                mood: .sleepy, title: Text(features: "Keine Köder-Einträge"),
                message: Text(features: "Dieser Server bietet keine Köder-Einträge an."))
        } else if canaries == nil, let error {
            FeatureEmptyState(mood: .sad, title: Text(features: "Das hat nicht geklappt"),
                              message: Text(verbatim: error)) {
                Button {
                    Task { await load() }
                } label: {
                    Label(features: "Nochmal versuchen", uwuIcon: .refresh)
                }
                .uwuGlassButton()
            }
        } else if canaries == nil {
            ProgressView { Text(features: "Einen Moment …") }
                .frame(maxWidth: .infinity, maxHeight: .infinity)
        } else {
            list
        }
    }

    @ViewBuilder
    private var list: some View {
        let all = canaries ?? []
        List(selection: $selection) {
            if let error {
                Section {
                    Label { Text(verbatim: error) } icon: { UwUIcon(.warning, size: .sm) }
                        .foregroundStyle(.uwuDangerInk)
                }
            }
            Section {
                ForEach(all) { canary in
                    CanaryRow(canary: canary)
                        .tag(canary.id)
                        #if os(iOS)
                        .contentShape(Rectangle())
                        .onTapGesture { copy(canary) }
                        .swipeActions(edge: .trailing) {
                            Button(role: .destructive) {
                                deleting = canary
                            } label: {
                                Label(features: "Löschen", uwuIcon: .delete)
                            }
                        }
                        .swipeActions(edge: .leading) {
                            Button {
                                copy(canary)
                            } label: {
                                Label(features: "Kopieren", uwuIcon: .copy)
                            }
                            .tint(.uwuPinkSolid)
                            Button {
                                showingHits = canary
                            } label: {
                                Label(features: "Treffer", uwuIcon: .history)
                            }
                        }
                        #endif
                }
            } footer: {
                VStack(alignment: .leading, spacing: UwUSpacing.xs) {
                    if let limit {
                        Text(features: "\(all.count) von \(limit) Ködern benutzt")
                    }
                    if full {
                        Text(features: "Alle Köder sind vergeben. Lösch erst einen.")
                    }
                    Text(features: "Köder-Einträge werden nie automatisch ausgefüllt. Benutzt jemand einen, bekommst du einen Sicherheitshinweis vom Server.")
                }
            }
        }
        .overlay {
            if all.isEmpty {
                FeatureEmptyState(
                    mood: .uwu, title: Text(features: "Noch keine Köder."),
                    message: Text(features: "Ein Köder-Link oder Köder-Login verrät dir, wenn jemand in deinen Sachen wühlt.")
                ) {
                    Button {
                        creating = true
                    } label: {
                        Label(features: "Neuer Köder", uwuIcon: .add)
                    }
                    .uwuProminentButton()
                }
            }
        }
        .contextMenu(forSelectionType: Canary.ID.self) { ids in
            if let id = ids.first, let canary = all.first(where: { $0.id == id }) {
                Button {
                    copy(canary)
                } label: {
                    Label(features: "Kopieren", uwuIcon: .copy)
                }
                Button {
                    showingHits = canary
                } label: {
                    Label(features: "Treffer", uwuIcon: .history)
                }
                Divider()
                Button(role: .destructive) {
                    deleting = canary
                } label: {
                    Label(features: "Löschen", uwuIcon: .delete)
                }
                .disabled(busy)
            }
        } primaryAction: { ids in
            if let id = ids.first, let canary = all.first(where: { $0.id == id }) {
                copy(canary)
            }
        }
        #if os(macOS)
        .onDeleteCommand {
            if let canary = selected { deleting = canary }
        }
        .onCopyCommand {
            guard let canary = selected else { return [] }
            copy(canary)
            return []
        }
        #endif
        .refreshable { await load() }
    }

    @ToolbarContentBuilder
    private var toolbar: some ToolbarContent {
        ToolbarItem(placement: .primaryAction) {
            Button {
                creating = true
            } label: {
                Label(features: "Neuer Köder", uwuIcon: .add)
            }
            .keyboardShortcut("n", modifiers: .command)
            .disabled(!available || busy || full)
            .help(Text(features: "Neuer Köder"))
        }
        #if os(macOS)
        ToolbarItem {
            Button {
                Task { await load() }
            } label: {
                Label(features: "Neu laden", uwuIcon: .refresh)
            }
            .keyboardShortcut("r", modifiers: .command)
            .disabled(!available)
            .help(Text(features: "Neu laden"))
        }
        #endif
    }

    // MARK: Actions

    private func load() async {
        guard available else { return }
        do {
            let list = try await model.core.canaries()
            canaries = list.data
            limit = list.limit
            error = nil
        } catch {
            self.error = CanaryError.text(error)
            canaries = canaries ?? []
        }
    }

    private func copy(_ canary: Canary) {
        Task {
            do {
                try await model.core.copyText(text: CanaryRow.bait(canary))
                FeatureToasts.shared.show(
                    canary.type == "link" ? copiedLinkText() : copiedAddressText())
            } catch {
                FeatureToasts.shared.show(error: error)
            }
        }
    }

    private func remove(_ canary: Canary) {
        busy = true
        Task {
            defer { busy = false }
            do {
                try await model.core.deleteCanary(id: canary.id)
                if selection == canary.id { selection = nil }
                FeatureToasts.shared.show(featureString("Gelöscht."))
                await load()
            } catch {
                FeatureToasts.shared.show(CanaryError.text(error), danger: true)
            }
        }
    }

    private func create(kind: String, name: String, username: String?) async throws {
        _ = try await model.core.createCanary(kind: kind, name: name, username: username)
        await load()
    }
}

/// The core's failure as a friendly text: limit reached, too fast, or feature switched off.
enum CanaryError {
    static func text(_ error: any Error) -> String {
        let failure = Core.failure(error)
        switch failure.kind {
        case "quota": return featureString("Das Limit für Köder-Einträge ist erreicht.")
        case "rate-limited": return featureString("Zu viele Anfragen. Versuch es gleich nochmal.")
        case "feature-off": return featureString("Dieser Server bietet keine Köder-Einträge an.")
        default: return failure.message
        }
    }
}

// MARK: Row

/// One canary: its bait (link or address), what kind it is, hits and last hit, its item.
struct CanaryRow: View {
    let canary: Canary

    static func bait(_ canary: Canary) -> String {
        (canary.type == "link" ? canary.url : canary.email) ?? ""
    }

    private var subtitle: String {
        var parts = [canary.type == "link" ? featureString("Köder-Link") : featureString("Köder-Login")]
        if let name = canary.itemName, !name.isEmpty { parts.append(name) }
        parts.append(featureString("\(canary.hits) Treffer"))
        if let when = FeatureDate.short(canary.lastHit) {
            parts.append(featureString("zuletzt \(when)"))
        }
        return parts.joined(separator: " · ")
    }

    var body: some View {
        HStack(spacing: UwUSpacing.sm) {
            UwUIcon(canary.type == "link" ? .link : .maskedAddress, size: .md)
                .foregroundStyle(canary.hits > 0 ? Color.uwuDangerInk : Color.uwuPinkSolid)
                .accessibilityHidden(true)
            VStack(alignment: .leading, spacing: 2) {
                Text(verbatim: Self.bait(canary))
                    .uwuFont(.callout, weight: .medium)
                    .monospaced()
                    .lineLimit(1)
                    .minimumScaleFactor(0.75)
                    .truncationMode(.middle)
                    .foregroundStyle(Color.uwuInk)
                Text(verbatim: subtitle)
                    .uwuFont(.caption)
                    .foregroundStyle(.uwuMuted)
                    .lineLimit(2)
            }
            Spacer(minLength: UwUSpacing.xs)
        }
        .padding(.vertical, 2)
        .contentShape(Rectangle())
        .accessibilityElement(children: .combine)
        .accessibilityHint(Text(features: "Antippen kopiert den Köder."))
        #if os(macOS)
        .help(Text(features: "Köder kopieren"))
        #endif
    }
}

// MARK: Hits

/// The latest hits on one canary: when, what happened, from where, and whether the address
/// was blocked.
struct CanaryHitsSheet: View {
    let canary: Canary

    @Environment(AppModel.self) private var model
    @Environment(\.dismiss) private var dismiss
    @State private var hits: [CanaryHit]?
    @State private var error: String?

    static func event(_ hit: CanaryHit) -> String {
        switch hit.event {
        case "opened": return featureString("Link geöffnet")
        case "submitted": return featureString("Anmeldung abgeschickt")
        default: return featureString("Anmeldeversuch")
        }
    }

    static func details(_ hit: CanaryHit) -> String {
        var parts: [String] = []
        if let when = FeatureDate.short(hit.date) { parts.append(when) }
        if let ip = hit.ip, !ip.isEmpty { parts.append(ip) }
        if let place = hit.place, !place.isEmpty { parts.append(place) }
        if let user = hit.username, !user.isEmpty { parts.append(featureString("als \(user)")) }
        if hit.blocked {
            parts.append(featureString("Adresse gesperrt"))
        } else if hit.spared {
            parts.append(featureString("nicht gesperrt (deine Adresse)"))
        }
        return parts.joined(separator: " · ")
    }

    var body: some View {
        NavigationStack {
            Group {
                if let error {
                    FeatureEmptyState(mood: .sad, title: Text(features: "Das hat nicht geklappt"),
                                      message: Text(verbatim: error))
                } else if let hits, hits.isEmpty {
                    FeatureEmptyState(mood: .uwu, title: Text(features: "Noch keine Treffer."),
                                      message: Text(verbatim: CanaryRow.bait(canary)))
                } else if let hits {
                    List(hits) { hit in
                        VStack(alignment: .leading, spacing: 2) {
                            Text(verbatim: Self.event(hit))
                                .uwuFont(.callout, weight: .medium)
                                .foregroundStyle(Color.uwuInk)
                            Text(verbatim: Self.details(hit))
                                .uwuFont(.caption)
                                .foregroundStyle(.uwuMuted)
                            if let agent = hit.userAgent, !agent.isEmpty {
                                Text(verbatim: agent)
                                    .uwuFont(.caption)
                                    .foregroundStyle(.uwuMuted)
                                    .lineLimit(2)
                                    .truncationMode(.middle)
                            }
                        }
                        .accessibilityElement(children: .combine)
                    }
                } else {
                    ProgressView { Text(features: "Einen Moment …") }
                        .frame(maxWidth: .infinity, maxHeight: .infinity)
                }
            }
            .navigationTitle(Text(features: "Treffer"))
            #if os(iOS)
            .navigationBarTitleDisplayMode(.inline)
            #endif
            .toolbar {
                ToolbarItem(placement: .confirmationAction) {
                    Button {
                        dismiss()
                    } label: {
                        Text(features: "Fertig")
                    }
                }
            }
            .task {
                do {
                    hits = try await model.core.canaryHits(id: canary.id)
                } catch {
                    self.error = CanaryError.text(error)
                }
            }
        }
        #if os(iOS)
        .presentationDetents([.medium, .large])
        #else
        .frame(minWidth: 440, minHeight: 360)
        #endif
    }
}

// MARK: New

/// A new canary: kind, name for the vault item, and for a link optionally a user name.
struct CanaryNewSheet: View {
    let create: (_ kind: String, _ name: String, _ username: String?) async throws -> Void

    @Environment(\.dismiss) private var dismiss
    @State private var kind = "link"
    @State private var name = ""
    @State private var username = ""
    @State private var busy = false
    @State private var error: String?
    @State private var made = 0
    @FocusState private var focused: Bool

    private var trimmedName: String { name.trimmingCharacters(in: .whitespacesAndNewlines) }

    var body: some View {
        NavigationStack {
            Form {
                Section {
                    Picker(selection: $kind) {
                        Text(features: "Köder-Link").tag("link")
                        Text(features: "Köder-Login").tag("login")
                    } label: {
                        Text(features: "Art")
                    }
                    .pickerStyle(.segmented)
                } footer: {
                    if kind == "link" {
                        Text(features: "Einen Link legst du irgendwo als Köder aus. Öffnet ihn jemand, merkt es der Server.")
                    } else {
                        Text(features: "Ein Login für diesen Server mit einer Falle-Adresse. Versucht es jemand, merkt es der Server.")
                    }
                }
                if let error {
                    Section {
                        Label { Text(verbatim: error) } icon: { UwUIcon(.warning, size: .sm) }
                            .foregroundStyle(.uwuDangerInk)
                    }
                }
                Section {
                    TextField(text: $name, prompt: Text(features: "z. B. Alter Router")) {
                        Text(features: "Name")
                    }
                    .focused($focused)
                    if kind == "link" {
                        TextField(text: $username, prompt: Text(features: "optional")) {
                            Text(features: "Benutzername")
                        }
                        .autocorrectionDisabled()
                        #if os(iOS)
                        .textInputAutocapitalization(.never)
                        #endif
                    }
                } footer: {
                    Text(features: "So heißt der Eintrag im Tresor. Er verlangt das Master-Passwort und wird nie automatisch ausgefüllt.")
                }
            }
            .formStyle(.grouped)
            .navigationTitle(Text(features: "Neuer Köder"))
            #if os(iOS)
            .navigationBarTitleDisplayMode(.inline)
            #endif
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button(role: .cancel) {
                        dismiss()
                    } label: {
                        Text(features: "Abbrechen")
                    }
                    .disabled(busy)
                }
                ToolbarItem(placement: .confirmationAction) {
                    Button {
                        Task { await submit() }
                    } label: {
                        if busy {
                            Text(features: "Erstellt …")
                        } else {
                            Text(features: "Erstellen")
                        }
                    }
                    .disabled(busy || trimmedName.isEmpty)
                    .keyboardShortcut(.defaultAction)
                }
            }
        }
        .interactiveDismissDisabled(busy)
        .sensoryFeedback(.success, trigger: made)
        .onAppear { focused = true }
        #if os(iOS)
        .presentationDetents([.medium, .large])
        #else
        .frame(minWidth: 440, minHeight: 360)
        #endif
    }

    private func submit() async {
        busy = true
        error = nil
        defer { busy = false }
        let user = username.trimmingCharacters(in: .whitespacesAndNewlines)
        do {
            try await create(kind, trimmedName, kind == "link" && !user.isEmpty ? user : nil)
            made += 1
            dismiss()
        } catch {
            self.error = CanaryError.text(error)
        }
    }
}
