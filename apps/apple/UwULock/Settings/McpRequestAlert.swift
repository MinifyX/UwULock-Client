import SwiftUI

/// An MCP client's tool call that needs a yes (the `mcp-request` event): one question per call,
/// nothing remembered. The core denies it by itself after a while or when the vault locks; the
/// sheet then goes away with `model.mcpRequest`. Like McpRequestDialog.tsx: Return and Escape
/// say no, and the yes only works after a moment, so a keypress meant for something else when
/// the window comes up can't allow anything.
struct McpRequestAlert: ViewModifier {
    @Environment(AppModel.self) private var model

    func body(content: Content) -> some View {
        content.sheet(item: Binding(get: { model.mcpRequest }, set: { if $0 == nil { model.mcpRequest = nil } })) {
            request in
            McpRequestSheet(request: request)
        }
    }

    static func message(_ request: McpRequest) -> String {
        let client = request.client.isEmpty ? prefStr("Unbekanntes Programm") : request.client
        let item = request.item ?? ""
        var lines = [prefStr("„\(client)“ (Name vom Programm selbst angegeben, nicht geprüft) möchte:")]
        switch request.tool {
        case "get_username": lines.append(prefStr("den Benutzernamen von „\(item)“ lesen"))
        case "get_password": lines.append(prefStr("das Passwort von „\(item)“ lesen"))
        case "get_totp": lines.append(prefStr("den Einmalcode von „\(item)“ lesen"))
        case "update_password": lines.append(prefStr("das Passwort von „\(item)“ ändern"))
        case "create_login":
            lines.append(prefStr("den Eintrag „\(item)“ anlegen"))
            if let username = request.username { lines.append(prefStr("Benutzername: \(username)")) }
        default: lines.append(request.tool)
        }
        // For an existing item: its first host and folder, to tell items of the same name apart.
        if let uri = request.uri { lines.append(prefStr("Adresse: \(uri)")) }
        if let folder = request.folder { lines.append(prefStr("Ordner: \(folder)")) }
        if request.tool == "create_login" && request.password { lines.append(prefStr("mit Passwort")) }
        if request.waiting > 0 {
            lines.append(prefStr("Danach warten noch \(request.waiting) weitere Anfragen."))
        }
        return lines.joined(separator: "\n")
    }
}

private struct McpRequestSheet: View {
    let request: McpRequest
    @Environment(AppModel.self) private var model
    @State private var armed = false

    /// How long the yes stays off after a question turns up (ARM_AFTER on the desktop).
    private static let armAfter = Duration.milliseconds(700)

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            Text(prefStr("Anfrage eines KI-Assistenten")).font(.headline)
            Text(McpRequestAlert.message(request)).fixedSize(horizontal: false, vertical: true)
            HStack {
                Spacer()
                Button(prefStr("Ablehnen"), role: .cancel) { answer(allow: false) }
                    .keyboardShortcut(.defaultAction)
                Button(prefStr("Erlauben")) { answer(allow: true) }
                    .disabled(!armed)
            }
        }
        .padding(20)
        .frame(minWidth: 360, maxWidth: 480)
        .task(id: request.id) {
            armed = false
            try? await Task.sleep(for: Self.armAfter)
            if !Task.isCancelled { armed = true }
        }
    }

    private func answer(allow: Bool) {
        model.mcpRequest = nil
        // Already over (timed out, locked): the core said no by itself.
        Task { try? await model.core.mcpAnswer(id: request.id, allow: allow) }
    }
}
