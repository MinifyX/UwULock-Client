# MCP server for AI assistants

UwULock can act as an [MCP](https://modelcontextprotocol.io) server (Model Context Protocol,
revision 2025-06-18) for AI assistants on the same computer: Claude Desktop, Claude Code, local
agents, any MCP client. Counts and search results are free to read; every username, password and
one-time code, and every write, needs a "yes" from the person in UwULock, one call at a time.
Code: `crates/uwulock-app/src/mcp/` (`mod.rs` listener, `rpc.rs` JSON-RPC, tools and questions,
`bridge.rs` stdio bridge).

## Switching it on

Off by default. Settings → Security → "KI-Assistenten (MCP)" (Tauri desktop app and the native
macOS app; not on Android or iOS). The first switch on creates the token; Settings shows the
address, the token for copying, "Neuer Token" (every client needs the new one) and config
snippets. Switching off stops the listener at once, turns down every open question, forgets the
token and deletes `mcp-token`; switching on again makes a new token.

The sandboxed macOS app needs `com.apple.security.network.server` for the listener
(`apps/apple/Config/UwULock-macOS.entitlements`).

Files in UwULock's data directory:

| File        | Content                                                              |
| ----------- | -------------------------------------------------------------------- |
| `mcp.json`  | `{"enabled": bool, "port": 8748}`; the port can only be changed here |
| `mcp-token` | 64 hex characters (32 random bytes), mode 0600                       |

`mello.json` and `mello-token` from the earlier status link are deleted on start.

## Client configuration

stdio, for clients that start a program (Claude Desktop's `claude_desktop_config.json`). The
command is UwULock's own binary (Settings shows its path); `mcp` as first argument makes it a
bridge to the running app instead of opening a window:

```json
{
  "mcpServers": {
    "uwulock": {
      "command": "/Applications/UwULock.app/Contents/MacOS/UwULock",
      "args": ["mcp"]
    }
  }
}
```

Streamable HTTP, for clients that take a URL and headers (Claude Code:
`claude mcp add --transport http uwulock http://127.0.0.1:8748/mcp --header "Authorization: Bearer <token>"`):

```json
{
  "mcpServers": {
    "uwulock": {
      "type": "http",
      "url": "http://127.0.0.1:8748/mcp",
      "headers": { "Authorization": "Bearer <token>" }
    }
  }
}
```

UwULock has to be running with the switch on either way. Browser-based clients (MCP Inspector in a
browser) are turned away: they send an `Origin`.

### The stdio bridge

`UwULock mcp` reads one JSON-RPC message per line from stdin, POSTs it to
`http://127.0.0.1:<port>/mcp` with the port from `mcp.json`, signed with the token from
`mcp-token` (read for every message, so a new token works without restarting the client), keeps
the `Mcp-Session-Id` from `initialize`, and writes the answer as one line to stdout; nothing for a
notification (202). Each message goes on its own thread, so a question waiting for the person
holds up neither a `ping` nor the next call; answers can come back in any order. When the app
doesn't answer, is switched off, turns the signature down or an answer isn't signed back, a
request gets a JSON-RPC error (`-32000`) saying so. Answers are read up to 1 MiB.

The bridge never sends the token itself, so a program that took the port while UwULock was closed
learns nothing it could use later, and its answers aren't passed on:

- Request: `Authorization: UwULock-HMAC <unix time>.<nonce>.<mac>`, the nonce 16 random bytes in
  hex, the mac `HMAC-SHA256(token, "uwulock-mcp request\n<time>\n<nonce>\n" + body)` in hex. The
  server takes it once the body is in: the right mac, a time within 30 seconds of its own, a nonce
  it hasn't seen in that time (at most 1024 remembered).
- Answer: `X-UwULock-Proof: HMAC-SHA256(token, "uwulock-mcp reply\n\n<nonce>\n" + body)`; a
  2xx answer without the right proof is dropped. It opens no window, touches no vault and
  writes only errors to stderr. The data folder is `UWULOCK_DATA_DIR`, else Tauri's
  `app_data_dir` for `app.uwulock.desktop` (`mcp::bridge::desktop_dir`); the macOS app passes its
  own (`mcp_bridge(dataDir:)` over UniFFI).

## The request

```
POST /mcp HTTP/1.1
Host: 127.0.0.1:8748
Authorization: Bearer <token>
Content-Type: application/json
Content-Length: 46

{"jsonrpc":"2.0","id":1,"method":"tools/list"}
```

One JSON-RPC 2.0 message per request; batches (arrays) get `-32600`. A request gets `200` with
`Content-Type: application/json` (never an event stream); a notification or a response gets `202`
without a body. Methods: `initialize`, `ping`, `tools/list`, `tools/call`; anything else is
`-32601`.

`initialize` answers with the client's `protocolVersion` if it is `2025-06-18`, `2025-03-26` or
`2024-11-05`, else `2025-06-18`; `capabilities: {"tools": {"listChanged": false}}`,
`serverInfo: {"name": "uwulock", …}`, and an `Mcp-Session-Id` header. The session only names the
client in questions (`clientInfo.name`, as the client says); an unknown or missing session id is
no error. The last 16 sessions are remembered.

## Tools

Only the personal vault of the account on screen: no organisation's item, no item with the master
password re-prompt, nothing in the trash, no canary (honeypot) item. Such an item is "No such
item." for every tool, the same as one that isn't there.

| Tool                | Arguments                                                                                                                                                        | Asks? | Answer (text content)                                                 |
| ------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------- | ----- | --------------------------------------------------------------------- |
| `vault_status`      | –                                                                                                                                                                | no    | `{"locked", "entries", "weak", "reused"}`, counts `null` while locked |
| `search_items`      | `query` (name, folder or domain, case-insensitive; empty lists), `limit` 1–50 (20)                                                                               | no    | `[{"id", "name", "type", "folder", "domains", "weak", "reused"}]`     |
| `get_username`      | `id`                                                                                                                                                             | yes   | the username                                                          |
| `get_password`      | `id`                                                                                                                                                             | yes   | the password                                                          |
| `get_totp`          | `id`                                                                                                                                                             | yes   | `{"code", "secondsLeft"}`                                             |
| `generate_password` | `length` 5–128, `lowercase`, `uppercase`, `digits`, `symbols`, `avoidAmbiguous`; or `passphrase: true`, `words` 3–20, `separator`, `capitalize`, `includeNumber` | no    | the password                                                          |
| `create_login`      | `name`, `username`, `password`, `uri`, `folder` (an existing folder's name)                                                                                      | yes   | `{"id"}`                                                              |
| `update_password`   | `id`, `password`                                                                                                                                                 | yes   | `Saved.` (the old password goes to the item's history)                |

`vault_status` counts the whole open vault as Vault health does (`entries` without the trash).
Search results never carry usernames, passwords, notes, codes or custom fields. `type` is
`login`, `note`, `card`, `identity`, `ssh-key` or `wifi`.

A tool that needs the vault while it is locked answers at once with an error ("The vault is
locked …"), without asking. A tool error is `{"content": [{"type": "text", …}], "isError": true}`;
an unknown tool is the JSON-RPC error `-32602`.

### The question

Each call of a tool marked "asks" shows one question in UwULock (the window comes to the front,
the page gets `mcp-request`): the client's name (self-reported, unchecked), the tool, the item's
name and, for an existing item, its first host and its folder (so two items of the same name can
be told apart); for `create_login` also the username, address and folder that will be written, and that a
password will be written, never the password itself. Nothing is remembered: the next call asks
again. The yes only works after 700 ms, and Return or Escape mean no (desktop and macOS alike).

- No answer within 55 seconds (below the usual client timeout of a minute) is a no.
- Locking the vault or switching the server off turns down every open question; a lock between
  the question and the answer voids a yes.
- At most 4 questions wait at once; more are turned down straight away.
- A caller that closes its connection takes its question along.
- The item is read again after the yes: if it left the reach meanwhile, the answer is "No such
  item.".

Commands for the page: `mcp_request` (the first question or `null`:
`{id, client, tool, item, username, uri, folder, password, waiting}`) and
`mcp_answer {id, answer: "allow" | "deny"}`.

## Status codes

Checked in this order; the vault is only looked at after the token matched.

| Code | When                                                                                                                                                                                                                      |
| ---- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| 400  | malformed head, not HTTP/1.x, a second `Host`/`Authorization`/`Content-Length`/`Mcp-Session-Id`, any `Transfer-Encoding`, a body shorter than announced, unparseable JSON (`-32700`), a batch or an invalid id (`-32600`) |
| 403  | an `Origin` header (a browser page), or `Host` isn't `127.0.0.1:<port>` / `localhost:<port>` (DNS rebinding)                                                                                                              |
| 404  | any path but `/mcp`                                                                                                                                                                                                       |
| 405  | any method but `POST` (no `GET` event stream, no `DELETE`; `Allow: POST`)                                                                                                                                                 |
| 401  | no or a wrong token or signature (`WWW-Authenticate: Bearer`)                                                                                                                                                             |
| 411  | no `Content-Length`                                                                                                                                                                                                       |
| 413  | body over 64 KiB                                                                                                                                                                                                          |
| 431  | request head over 8 KiB                                                                                                                                                                                                   |
| 200  | a JSON-RPC answer                                                                                                                                                                                                         |
| 202  | a notification or a response, taken                                                                                                                                                                                       |

Every answer closes the connection.

## Security

- Listens on `127.0.0.1` only; peers that aren't loopback are dropped.
- The token and the bridge's mac are compared in constant time (on SHA-256 digests).
- At most 32 connections are read at once, and a request has 2 seconds to arrive, so idle
  connections without a token give up their place soon. At most eight let-in requests are
  answered at once.
- "Neuer Token" only works while the server is on; off means no token at all.
- Other local programs can reach the port, so they too need the token. With it they get counts,
  search results (names, folders, domains) and generated passwords; secrets and writes only with
  the person's yes.
- Reading is not activity: asking never keeps the vault unlocked. A yes is (the person clicked).
- Secrets are never logged; request and answer buffers are wiped after use.
- Known and accepted: the client's name in the question is what the client says; anything with the
  token can claim any name. Each `vault_status` and `search_items` works out weak and reused
  passwords from the open vault, as Vault health does. A question holds its connection for up to
  55 seconds. `notifications/cancelled` is ignored (a closed connection is not).
