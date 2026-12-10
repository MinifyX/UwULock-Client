import Foundation

/// The system the AutoFill provider status is about.
enum ProviderPlatform: String, Codable, Sendable, CaseIterable {
    case ios
    case macos
    case android
    case none
}

/// Whether UwULock is the system's AutoFill provider for passwords and passkeys.
struct ProviderView: Codable, Sendable, Equatable, Hashable {
    var platform: ProviderPlatform
    /// This system can have UwULock as its provider.
    var supported: Bool
    /// Switched on in the system; nil when it does not say.
    var enabled: Bool?
    /// The system asks itself (iOS 18+, macOS 15+, Android); otherwise the settings open.
    var direct: Bool
    /// Android: the autofill service is UwULock's too.
    var autofill: Bool?
    /// iOS and macOS: UwULock's own setting that leaves the extension its list.
    var list: Bool
}

/// What `autofill_provider_request` asks the system for.
enum AutofillTarget: String, Codable, Sendable, CaseIterable {
    /// Passwords and passkeys.
    case credentials
    /// Android's autofill service.
    case autofill
}

/// What the AutoFill extension logged on this device: hosts, counts and short id prefixes,
/// never a password, a user name or a full address.
struct AutofillLog: Codable, Sendable, Equatable, Hashable {
    var supported: Bool
    var lines: [String]
    var problem: String?
}

/// The system the Safari extension is about.
enum SafariPlatform: String, Codable, Sendable, CaseIterable {
    case macos
    case ios
    case none
}

/// The Safari extension the Apple builds carry.
struct SafariView: Codable, Sendable, Equatable, Hashable {
    var platform: SafariPlatform
    /// This build carries the extension.
    var available: Bool
    /// Switched on in Safari; nil when Safari does not say (iOS).
    var enabled: Bool?
}

/// The MCP server on 127.0.0.1 for AI assistants (docs/mcp.md): off by default.
struct McpServer: Codable, Sendable, Equatable, Hashable {
    var enabled: Bool
    /// Listening right now.
    var running: Bool
    var port: Int
    /// The endpoint: `http://127.0.0.1:<port>/mcp`.
    var url: String
    /// Only while the server is on.
    var token: String?
    /// Why it isn't listening, e.g. the port is taken.
    var problem: String?
    /// This program's absolute path, for the stdio config (`args: ["mcp"]`).
    var command: String?
}

/// A tool call of an MCP client that waits for the person's yes (`mcp_request`).
struct McpRequest: Codable, Sendable, Equatable, Hashable, Identifiable {
    var id: UInt64
    /// The client's own name for itself: unchecked, may be empty.
    var client: String
    /// `get_username`, `get_password`, `get_totp`, `create_login` or `update_password`.
    var tool: String
    /// The item's name, or the new item's name for `create_login`.
    var item: String?
    /// Only for `create_login`.
    var username: String?
    var uri: String?
    var folder: String?
    /// A password will be written (it never reaches the app's UI).
    var password: Bool
    /// More questions after this one.
    var waiting: Int
}
