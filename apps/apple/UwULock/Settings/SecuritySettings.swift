import SwiftUI
import UwUDesign

/// Settings → Sicherheit: auto-lock, clearing the clipboard, locking with the system,
/// Face ID / Touch ID, "Jetzt sperren".
struct SecuritySettings: View {
    @Environment(AppModel.self) private var model
    @AppStorage(AppSettingsKey.autoLock) private var autoLock = 15
    @AppStorage(AppSettingsKey.clipboardClear) private var clipboardClear = 30
    @AppStorage(AppSettingsKey.lockWithSystem) private var lockWithSystem = true
    @State private var helloBusy = false
    @State private var helloProblem: String?
    #if os(macOS)
    @State private var mcp: McpServer?
    @State private var mcpProblem: String?
    #endif

    var body: some View {
        Form {
            Section {
                Picker(prefStr("Automatisch sperren"), selection: $autoLock) {
                    ForEach(SecurityPrefs.autoLockChoices, id: \.self) { Text(Self.autoLockLabel($0)).tag($0) }
                }
            } footer: {
                Text(prefStr("Nach so langer Zeit ohne Eingabe sperrt UwULock den Tresor und vergisst alles Entschlüsselte. Beim Beenden ist er immer gesperrt."))
            }

            Section {
                #if os(macOS)
                Toggle(prefStr("Mit dem Computer sperren"), isOn: $lockWithSystem)
                #else
                Toggle(prefStr("Im Hintergrund sperren"), isOn: $lockWithSystem)
                #endif
            } footer: {
                #if os(macOS)
                Text(prefStr("Sperrt UwULock, sobald der Bildschirm gesperrt wird oder der Computer in den Ruhezustand geht."))
                #else
                Text(prefStr("Sperrt UwULock, wenn es eine Minute oder länger im Hintergrund war."))
                #endif
            }

            Section {
                Picker(prefStr("Zwischenablage leeren"), selection: $clipboardClear) {
                    ForEach(SecurityPrefs.clipboardChoices, id: \.self) { Text(Self.clipboardLabel($0)).tag($0) }
                }
            } footer: {
                Text(prefStr("Kopierte Werte verschwinden danach wieder – aber nur, wenn inzwischen nichts anderes kopiert wurde."))
            }

            if let hello = model.status?.hello {
                Section {
                    Toggle(isOn: Binding(get: { hello }, set: setHello)) {
                        Label(Biometrics.unlockLabel(model.status?.helloKind), uwuIcon: Biometrics.icon(model.status?.helloKind))
                    }
                    .disabled(helloBusy || model.phase != .unlocked)
                } footer: {
                    VStack(alignment: .leading, spacing: UwUSpacing.xxs) {
                        Text(Biometrics.description)
                        if let helloProblem {
                            Text(helloProblem).foregroundStyle(.uwuDangerInk)
                        }
                    }
                }
            }

            #if os(macOS)
            if let mcp {
                mcpSection(mcp)
            }
            #endif

            Section {
                Button {
                    model.lock()
                } label: {
                    Label(prefStr("Jetzt sperren"), uwuIcon: .locked)
                }
                .disabled(model.phase != .unlocked)
            } footer: {
                #if os(macOS)
                Text(prefStr("Auch mit \("⌘L"), von überall in UwULock."))
                #endif
            }
        }
        .formStyle(.grouped)
        .navigationTitle(Text(prefStr("Sicherheit")))
        .onChange(of: autoLock) { model.applySecurity() }
        .onChange(of: clipboardClear) { model.applySecurity() }
        .onChange(of: lockWithSystem) { model.applySecurity() }
        #if os(macOS)
        .task { mcp = try? await model.core.mcpServer() }
        #endif
    }

    #if os(macOS)
    /// The MCP server for AI assistants (docs/mcp.md).
    private func mcpSection(_ server: McpServer) -> some View {
        Section {
            Toggle(prefStr("KI-Assistenten (MCP)"), isOn: Binding(get: { server.enabled }, set: { on in
                changeMcp { try await model.core.setMcpServer(enabled: on) }
            }))
            if server.enabled, let token = server.token {
                LabeledContent(prefStr("Token")) {
                    HStack {
                        Button(prefStr("Kopieren")) {
                            Task { try? await model.core.copyGenerated(text: token) }
                        }
                        Button(prefStr("Neuer Token")) {
                            changeMcp { try await model.core.mcpServerRenew() }
                        }
                    }
                }
                if let command = server.command {
                    LabeledContent(prefStr("Einrichtung für Claude Desktop (stdio)")) {
                        Button(prefStr("Kopieren")) {
                            let config = Self.mcpConfig(["command": command, "args": ["mcp"]])
                            Task { try? await model.core.copyText(text: config) }
                        }
                    }
                }
                LabeledContent(prefStr("Einrichtung über HTTP")) {
                    Button(prefStr("Kopieren")) {
                        let config = Self.mcpConfig([
                            "type": "http", "url": server.url,
                            "headers": ["Authorization": "Bearer \(token)"],
                        ])
                        Task { try? await model.core.copyGenerated(text: config) }
                    }
                }
            }
        } footer: {
            VStack(alignment: .leading, spacing: UwUSpacing.xxs) {
                Text(prefStr("Lässt KI-Assistenten wie Claude Desktop oder Claude Code über das Model Context Protocol mit UwULock arbeiten. Sie finden Einträge deines persönlichen Tresors nur über Namen und Adressen. Benutzernamen, Passwörter und Codes lesen oder Einträge anlegen und ändern geht nur, wenn du jede einzelne Anfrage hier erlaubst. Nur auf diesem Computer erreichbar."))
                if server.enabled {
                    Text(prefStr("Adresse: \(server.url)"))
                    Text(prefStr("Beide Wege brauchen ein laufendes UwULock. Bei stdio steht kein Token in der Einrichtung."))
                }
                if server.enabled, let problem = server.problem {
                    Text(problem).foregroundStyle(.uwuDangerInk)
                }
                if let mcpProblem {
                    Text(mcpProblem).foregroundStyle(.uwuDangerInk)
                }
            }
        }
    }

    /// A client's `mcpServers` config with UwULock's entry, as JSON to paste.
    private static func mcpConfig(_ entry: [String: Any]) -> String {
        let config: [String: Any] = ["mcpServers": ["uwulock": entry]]
        let options: JSONSerialization.WritingOptions = [.prettyPrinted, .sortedKeys, .withoutEscapingSlashes]
        guard let data = try? JSONSerialization.data(withJSONObject: config, options: options) else { return "" }
        return String(decoding: data, as: UTF8.self)
    }

    private func changeMcp(_ action: @escaping () async throws -> McpServer) {
        mcpProblem = nil
        Task {
            do {
                mcp = try await action()
            } catch {
                mcpProblem = Core.failure(error).authMessage
            }
        }
    }
    #endif

    private func setHello(_ enabled: Bool) {
        helloBusy = true
        helloProblem = nil
        Task {
            defer { helloBusy = false }
            do {
                try await model.setBiometrics(enabled)
            } catch {
                let failure = Core.failure(error)
                if failure.kind != "biometric-cancelled" { helloProblem = failure.authMessage }
            }
        }
    }

    static func autoLockLabel(_ minutes: Int) -> String {
        switch minutes {
        case 0: prefStr("Nie (nur beim Beenden)")
        case 1: prefStr("1 Minute")
        case 60: prefStr("1 Stunde")
        case ..<60: prefStr("\(String(minutes)) Minuten")
        default: prefStr("\(String(minutes / 60)) Stunden")
        }
    }

    static func clipboardLabel(_ seconds: Int) -> String {
        seconds == 0 ? prefStr("Nie") : prefStr("nach \(String(seconds)) Sekunden")
    }
}
