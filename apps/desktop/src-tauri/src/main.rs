// Keep the console window away on Windows release builds — a terminal app that
// opens a second stray terminal on launch looks broken.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    // `UwULock mcp`: the stdio bridge for MCP clients (docs/mcp.md), never the GUI.
    // A GUI-subsystem exe still gets the pipes a client hands it as inherited std
    // handles, so no AttachConsole here: that would swap them for a console.
    if std::env::args_os().nth(1).is_some_and(|arg| arg == "mcp") {
        let code = match uwulock_app::mcp::bridge::desktop_dir("app.uwulock.desktop") {
            Some(dir) => uwulock_app::mcp::bridge::run(&dir),
            None => {
                eprintln!("uwulock mcp: no data folder");
                1
            }
        };
        std::process::exit(code);
    }
    uwulock_desktop_lib::run()
}
