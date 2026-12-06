# Security review, 0.7.0-beta.9 (December 2026)

The review before 0.7.0-beta.9, done on 6 December 2026 over everything new since
`v0.7.0-beta.8`: canary items (Köder-Einträge) against UwULock Server 0.9's honeypot
(`/uwu/v1/honeypot/canaries`, contract in the server's `docs/uwu-api.md` §25). It was one
review pass over server and client together; the server part and its fixes are in the
server's `docs/security-review-0.9.md`. Severity as in 0.4 and 0.5.

## Fixed

| Finding         | Where                                    | Cause                                                                                                                                                                                           | Fix                                                                                                                                                |
| --------------- | ---------------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------- |
| **Medium** (M6) | creating a canary (Rust core, extension) | The canary's URIs point at the user's own server, so official Bitwarden clients offered the canary login on that server's login page and autofilled it — the owner would trip their own canary. | Every URI of a canary item gets match 5 ("Never"); old items get it on their next save.                                                            |
| **Low** (L6)    | canary detection                         | Canaries were recognised by URL/email only; a changed URL turned a canary into a normal item that autofills.                                                                                    | Hidden field `uwulock-canary` with the canary id (§25.1); URL/email only as fallback for old items. Marked items never autofill, in the trash too. |
| **Low**         | deleting a canary item                   | The server-side canary (link or trap address) stayed alive after its item was deleted.                                                                                                          | Deleting the item (trash and permanent) also deletes the canary; 404 is fine.                                                                      |
| **Info**        | extension                                | Delete confirmation used `window.confirm`.                                                                                                                                                      | The design `Dialog` with a danger button.                                                                                                          |

## Holds

- The server never sees the item's content: only token/address ↔ owner. The item is
  encrypted like any other.
- Hits shown to the owner (`/hits`) carry no entered password; the `/r/` page never stores one.
- Nothing new reaches the clipboard, logs or the network beyond the documented endpoints.

## Open

- The new Apple screens (canary list, hits sheet) were only built in CI, not tried on a device.
