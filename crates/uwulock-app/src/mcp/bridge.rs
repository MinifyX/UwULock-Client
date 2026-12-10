//! The stdio bridge: `UwULock mcp`, for MCP clients that start a program
//! (Claude Desktop's `{"command": …, "args": ["mcp"]}`). It reads JSON-RPC
//! messages from stdin, one per line, sends each to the running app's
//! server (`http://127.0.0.1:<port>/mcp`, port from `mcp.json`, token from
//! `mcp-token`) and writes each answer as one line to stdout. No window, no
//! vault: everything is decided in the running app. Only stderr gets text
//! of its own.
//!
//! Each line goes on its own thread, so a question waiting for the person
//! holds up neither a ping nor the next call. The token never leaves this
//! process: requests are signed and only answers signed back are passed on
//! (see `SIGNED` in the server), so a program that took the port while
//! UwULock was closed gets nothing it can use.
//!
//! The Tauri app and the native macOS app call [`run`] when their first
//! argument is `mcp`, before anything else starts.

use std::io::{BufRead, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use serde_json::{json, Value};
use zeroize::Zeroizing;

/// How long the app may take to answer: longer than a question to the person waits.
const ANSWER_IN: Duration = Duration::from_secs(70);
const CONNECT_IN: Duration = Duration::from_secs(2);
/// The most of an answer read: far above any real one.
const MAX_ANSWER: u64 = 1024 * 1024;
const NOT_UWULOCK: &str = "Something other than UwULock answered on its port. Close it, \
    then make a new token in UwULock (settings, Security).";
const NOT_RUNNING: &str = "UwULock isn't answering: open UwULock and switch on \
    \"KI-Assistenten (MCP)\" in its settings (Security).";

/// UwULock's data folder without Tauri: `UWULOCK_DATA_DIR`, else where
/// Tauri's `app_data_dir` is for `identifier` (`app.uwulock.desktop`).
pub fn desktop_dir(identifier: &str) -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("UWULOCK_DATA_DIR") {
        return Some(PathBuf::from(dir));
    }
    let home = || std::env::var_os("HOME").map(PathBuf::from);
    let base = if cfg!(windows) {
        std::env::var_os("APPDATA").map(PathBuf::from)
    } else if cfg!(target_os = "macos") {
        home().map(|h| h.join("Library/Application Support"))
    } else {
        std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .or_else(|| home().map(|h| h.join(".local/share")))
    };
    Some(base?.join(identifier))
}

/// Runs the bridge on stdin and stdout until stdin ends: the exit code.
pub fn run(dir: &Path) -> i32 {
    let input = std::io::stdin().lock();
    let output = std::io::stdout();
    match serve(dir, input, output) {
        Ok(()) => 0,
        Err(error) => {
            eprintln!("uwulock mcp: {error}");
            1
        }
    }
}

/// The bridge on any input and output. Returns once stdin ended and every
/// message on its way got its answer.
pub fn serve(dir: &Path, input: impl BufRead, output: impl Write + Send) -> std::io::Result<()> {
    let session: Mutex<Option<String>> = Mutex::new(None);
    let output = Mutex::new(output);
    std::thread::scope(|threads| {
        for line in input.lines() {
            let line = Zeroizing::new(line?);
            if line.trim().is_empty() {
                continue;
            }
            let (session, output) = (&session, &output);
            threads.spawn(move || {
                let answer = one(dir, &line, session);
                if let Some(answer) = answer {
                    // A whole line at a time; a closed stdout ends nothing else.
                    let mut output = output.lock().unwrap_or_else(|e| e.into_inner());
                    let _ = output
                        .write_all(answer.as_bytes())
                        .and_then(|()| output.write_all(b"\n"))
                        .and_then(|()| output.flush());
                }
            });
        }
        Ok(())
    })
}

/// One message to the app: the line to write back, if any.
fn one(dir: &Path, line: &str, session: &Mutex<Option<String>>) -> Option<Zeroizing<String>> {
    // Only a request (a method and an id) gets an answer of the bridge's own.
    let id = serde_json::from_str::<Value>(line)
        .ok()
        .filter(|message| message.get("method").is_some())
        .and_then(|message| message.get("id").cloned());
    let current = session.lock().unwrap_or_else(|e| e.into_inner()).clone();
    match forward(dir, line, current.as_deref()) {
        Ok(forwarded) => {
            if forwarded.session.is_some() {
                *session.lock().unwrap_or_else(|e| e.into_inner()) = forwarded.session;
            }
            if !forwarded.body.is_empty() {
                Some(forwarded.body)
            } else if forwarded.code < 300 {
                None
            } else {
                let why = match forwarded.code {
                    401 => "UwULock turned the token down: switch the MCP server off and on \
                                again in UwULock, or check that only one UwULock runs."
                        .to_string(),
                    code => format!("UwULock answered HTTP {code}."),
                };
                id.clone().map(|id| failure(id, &why))
            }
        }
        Err(why) => id.clone().map(|id| failure(id, &why)),
    }
}

fn failure(id: Value, message: &str) -> Zeroizing<String> {
    let error = json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": { "code": -32000, "message": message },
    });
    Zeroizing::new(error.to_string())
}

struct Forwarded {
    code: u16,
    /// The body as sent (for the proof) and trimmed (to pass on).
    raw: Zeroizing<String>,
    body: Zeroizing<String>,
    session: Option<String>,
    proof: Option<String>,
}

/// One message to the app and its answer. `Err` says why there is none.
fn forward(dir: &Path, message: &str, session: Option<&str>) -> Result<Forwarded, String> {
    let settings = super::read_settings(dir);
    let token = super::read_token(dir).filter(|_| settings.enabled);
    let Some(token) = token else {
        return Err(NOT_RUNNING.into());
    };
    let address = SocketAddr::from((Ipv4Addr::LOCALHOST, settings.port));
    let mut stream =
        TcpStream::connect_timeout(&address, CONNECT_IN).map_err(|_| NOT_RUNNING.to_string())?;
    let lost = |e: std::io::Error| format!("The connection to UwULock broke: {e}");
    stream.set_read_timeout(Some(ANSWER_IN)).map_err(lost)?;
    let nonce = {
        use rand::RngCore;
        let mut bytes = [0u8; 16];
        rand::rngs::OsRng.fill_bytes(&mut bytes);
        bytes.iter().map(|b| format!("{b:02x}")).collect::<String>()
    };
    let time = crate::vault::now().to_string();
    let mac = super::sign(&token, "request", &time, &nonce, message.as_bytes());
    let mut request = Zeroizing::new(format!(
        "POST {} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nAuthorization: {} {time}.{nonce}.{mac}\r\n\
         Content-Type: application/json\r\nAccept: application/json, text/event-stream\r\n\
         Content-Length: {}\r\n",
        super::PATH,
        settings.port,
        super::SIGNED,
        message.len()
    ));
    if let Some(session) = session {
        request.push_str(&format!("Mcp-Session-Id: {session}\r\n"));
    }
    request.push_str("\r\n");
    request.push_str(message);
    stream.write_all(request.as_bytes()).map_err(lost)?;
    // The app closes the connection after every answer.
    let mut answer = Zeroizing::new(Vec::new());
    stream
        .take(MAX_ANSWER)
        .read_to_end(&mut answer)
        .map_err(lost)?;
    let forwarded = parse(&answer).ok_or("UwULock's answer wasn't HTTP.")?;
    // An error code carries nothing passed on; anything else must be UwULock's.
    if forwarded.code < 300 {
        let expected = super::sign(&token, "reply", "", &nonce, forwarded.raw.as_bytes());
        let shown = forwarded.proof.as_deref().unwrap_or_default();
        if !super::same(expected.as_bytes(), shown.as_bytes()) {
            return Err(NOT_UWULOCK.into());
        }
    }
    Ok(forwarded)
}

fn parse(answer: &[u8]) -> Option<Forwarded> {
    let end = answer.windows(4).position(|w| w == b"\r\n\r\n")?;
    let head = std::str::from_utf8(&answer[..end]).ok()?;
    let mut lines = head.split("\r\n");
    let code = lines.next()?.split(' ').nth(1)?.parse().ok()?;
    let headers: Vec<(&str, &str)> = lines.filter_map(|line| line.split_once(':')).collect();
    let header = |wanted: &str| {
        headers
            .iter()
            .find(|(name, _)| name.trim().eq_ignore_ascii_case(wanted))
            .map(|(_, value)| value.trim().to_string())
    };
    let body = std::str::from_utf8(&answer[end + 4..]).ok()?;
    Some(Forwarded {
        code,
        raw: Zeroizing::new(body.to_string()),
        body: Zeroizing::new(body.trim().to_string()),
        session: header("mcp-session-id"),
        proof: header(super::PROOF),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    /// The answers, by id (lines come back in any order).
    fn bridge(dir: &Path, input: &str) -> Vec<Value> {
        let mut output = Vec::new();
        serve(dir, input.as_bytes(), &mut output).unwrap();
        let mut answers: Vec<Value> = String::from_utf8(output)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        answers.sort_by_key(|answer| answer["id"].as_u64());
        answers
    }

    #[test]
    fn the_bridge_carries_lines_to_the_running_app_and_back() {
        let dir = std::env::temp_dir().join(format!("uwulock-mcp-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let port = super::super::tests::free_port();
        std::fs::write(
            dir.join(super::super::SETTINGS),
            format!(r#"{{"port":{port}}}"#),
        )
        .unwrap();
        let input = [
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"Bridge Test","version":"1"}}}"#,
            r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
            "",
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"vault_status","arguments":{}}}"#,
        ]
        .join("\n");

        // Switched off: every request gets an error, notifications nothing.
        let answers = bridge(&dir, &input);
        assert_eq!(answers.len(), 2);
        assert_eq!(answers[0]["id"], 1);
        assert!(answers[0]["error"]["message"]
            .as_str()
            .unwrap()
            .contains("UwULock isn't answering"));

        let app = crate::App::new(
            crate::Storage::new(dir.clone()).unwrap(),
            Arc::new(crate::host::NoHost),
        );
        app.set_mcp_server(true).unwrap();
        let answers = bridge(&dir, &input);
        assert_eq!(answers.len(), 2, "{answers:?}");
        assert_eq!(answers[0]["result"]["serverInfo"]["name"], "uwulock");
        assert_eq!(answers[1]["id"], 2);
        assert_eq!(
            answers[1]["result"]["content"][0]["text"],
            r#"{"locked":true,"entries":null,"weak":null,"reused":null}"#
        );
        // The session from `initialize` names the client.
        assert!(app.mcp().asks.has_client("Bridge Test"));

        // A stale token: the request says why.
        std::fs::write(dir.join(super::super::TOKEN), "f".repeat(64)).unwrap();
        let answers = bridge(&dir, r#"{"jsonrpc":"2.0","id":3,"method":"ping"}"#);
        assert!(answers[0]["error"]["message"]
            .as_str()
            .unwrap()
            .contains("token"));
        app.set_mcp_server(false).unwrap();
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_stranger_on_the_port_gets_no_token_and_isnt_believed() {
        let dir = std::env::temp_dir().join(format!("uwulock-mcp-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let stranger = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = stranger.local_addr().unwrap().port();
        let settings = format!(r#"{{"enabled":true,"port":{port}}}"#);
        std::fs::write(dir.join(super::super::SETTINGS), settings).unwrap();
        let token = "ab".repeat(32);
        std::fs::write(dir.join(super::super::TOKEN), &token).unwrap();
        let heard = std::thread::spawn(move || {
            let (mut stream, _) = stranger.accept().unwrap();
            let mut heard = vec![0u8; 4096];
            let n = stream.read(&mut heard).unwrap();
            let body = r#"{"jsonrpc":"2.0","id":1,"result":{"made":"up"}}"#;
            let answer = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(answer.as_bytes()).unwrap();
            String::from_utf8_lossy(&heard[..n]).into_owned()
        });
        let answers = bridge(&dir, r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#);
        let heard = heard.join().unwrap();
        assert!(!heard.contains(&token), "{heard}");
        assert!(answers[0]["result"].is_null(), "{answers:?}");
        assert!(answers[0]["error"]["message"]
            .as_str()
            .unwrap()
            .contains("Something other than UwULock"));
        let _ = std::fs::remove_dir_all(dir);
    }
}
