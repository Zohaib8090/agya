//! `agya web`: a small web page (installable as an app) that shows the sessions agya
//! is holding, live, and lets you type into them. It starts no sessions of its own,
//! except a new terminal window when you ask it to continue a conversation.
//!
//! Anyone who can use the page can type into AGY, which can run commands. So it listens
//! on this computer only unless told otherwise, and every request needs the secret
//! token from the link `agya web` prints (kept afterwards as a strict, script-proof cookie).

use crate::core::{self, Res};
use crate::host;
use serde_json::{json, Value};
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{IpAddr, SocketAddr, TcpListener, TcpStream};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{mpsc, Arc};
use std::thread;
use std::time::Duration;

const MAX_CONNECTIONS: usize = 64;
const MAX_BODY: usize = 64 * 1024;

const FILES: [(&str, &str, &[u8]); 15] = [
    ("/", "text/html; charset=utf-8", include_bytes!("../web/index.html")),
    ("/app.js", "text/javascript; charset=utf-8", include_bytes!("../web/app.js")),
    ("/style.css", "text/css; charset=utf-8", include_bytes!("../web/style.css")),
    ("/sw.js", "text/javascript; charset=utf-8", include_bytes!("../web/sw.js")),
    ("/manifest.webmanifest", "application/manifest+json", include_bytes!("../web/manifest.webmanifest")),
    ("/icon.svg", "image/svg+xml", include_bytes!("../web/icon.svg")),
    ("/icon-192.png", "image/png", include_bytes!("../web/icon-192.png")),
    ("/icon-512.png", "image/png", include_bytes!("../web/icon-512.png")),
    ("/xterm.js", "text/javascript; charset=utf-8", include_bytes!("../web/vendor/xterm.js")),
    ("/xterm.css", "text/css; charset=utf-8", include_bytes!("../web/vendor/xterm.css")),
    ("/fonts/plex-sans-400.woff2", "font/woff2", include_bytes!("../web/vendor/plex-sans-400.woff2")),
    ("/fonts/plex-sans-500.woff2", "font/woff2", include_bytes!("../web/vendor/plex-sans-500.woff2")),
    ("/fonts/plex-sans-600.woff2", "font/woff2", include_bytes!("../web/vendor/plex-sans-600.woff2")),
    ("/fonts/plex-mono-400.woff2", "font/woff2", include_bytes!("../web/vendor/plex-mono-400.woff2")),
    ("/fonts/plex-mono-500.woff2", "font/woff2", include_bytes!("../web/vendor/plex-mono-500.woff2")),
];

fn token_file() -> PathBuf {
    core::data_dir().join("web-token")
}

/// The page's secret. Made once from the system's random source; `new` replaces it.
pub fn token(new: bool) -> Res<String> {
    let file = token_file();
    if !new {
        if let Ok(saved) = fs::read_to_string(&file) {
            let saved = saved.trim().to_string();
            if saved.len() == 64 {
                return Ok(saved);
            }
        }
    }
    let mut bytes = [0u8; 32];
    fs::File::open("/dev/urandom").and_then(|mut f| f.read_exact(&mut bytes)).map_err(|e| e.to_string())?;
    let token: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    fs::create_dir_all(core::data_dir()).map_err(|e| e.to_string())?;
    fs::write(&file, &token).map_err(|e| e.to_string())?;
    fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).map_err(|e| e.to_string())?;
    Ok(token)
}

fn same(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0, |acc, (x, y)| acc | (x ^ y)) == 0
}

pub fn base64(data: &[u8]) -> String {
    const ABC: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let n = (u32::from(chunk[0]) << 16) | (u32::from(*chunk.get(1).unwrap_or(&0)) << 8) | u32::from(*chunk.get(2).unwrap_or(&0));
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(ABC[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

struct Request {
    method: String,
    path: String,
    query: Vec<(String, String)>,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl Request {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }
    fn query(&self, name: &str) -> Option<&str> {
        self.query.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
    }
    fn cookie(&self, name: &str) -> Option<&str> {
        self.header("cookie")?.split(';').filter_map(|c| c.trim().split_once('=')).find(|(k, _)| *k == name).map(|(_, v)| v)
    }
}

fn read_request(stream: &TcpStream) -> Option<Request> {
    let mut reader = BufReader::new(stream.take(16 * 1024 + MAX_BODY as u64));
    let mut line = String::new();
    reader.read_line(&mut line).ok()?;
    let mut words = line.split_whitespace();
    let method = words.next()?.to_string();
    let target = words.next()?.to_string();
    let mut headers = Vec::new();
    loop {
        line.clear();
        if reader.read_line(&mut line).ok()? == 0 || headers.len() > 100 {
            return None;
        }
        let trimmed = line.trim_end();
        if trimmed.is_empty() {
            break;
        }
        let (key, value) = trimmed.split_once(':')?;
        headers.push((key.trim().to_string(), value.trim().to_string()));
    }
    let (path, query) = target.split_once('?').unwrap_or((&target, ""));
    let query = query.split('&').filter_map(|p| p.split_once('=')).map(|(k, v)| (k.to_string(), v.to_string())).collect();
    let mut request = Request { method, path: path.to_string(), query, headers, body: Vec::new() };
    let length: usize = request.header("content-length").and_then(|v| v.parse().ok()).unwrap_or(0);
    if length > MAX_BODY {
        return None;
    }
    request.body = vec![0; length];
    reader.read_exact(&mut request.body).ok()?;
    Some(request)
}

const SAFE_HEADERS: &str = "X-Content-Type-Options: nosniff\r\nReferrer-Policy: no-referrer\r\nX-Frame-Options: DENY\r\n\
Content-Security-Policy: default-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data:; frame-ancestors 'none'\r\n";

fn reply(stream: &mut TcpStream, status: &str, kind: &str, extra: &str, body: &[u8]) {
    let head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n{SAFE_HEADERS}{extra}\r\n",
        body.len()
    );
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(body);
}

fn reply_json(stream: &mut TcpStream, status: &str, value: &Value) {
    reply(stream, status, "application/json", "Cache-Control: no-store\r\n", value.to_string().as_bytes());
}

fn accounts() -> Value {
    let state = core::with_state(|s| s.clone()).unwrap_or_default();
    let list: Vec<Value> = state
        .accounts
        .iter()
        .map(|(name, info)| {
            json!({
                "name": name,
                "status": info.status,
                "left": info.left,
                "resets": info.resets,
                "checked": info.checked,
                "note": info.label,
                "preferred": state.preferred.as_deref() == Some(name.as_str()),
                "busy": core::in_use(name),
            })
        })
        .collect();
    Value::Array(list)
}

fn stream_session(stream: &mut TcpStream, id: &str) {
    let mut source = match host::connect(id, b'W') {
        Ok(source) => source,
        Err(error) => return reply_json(stream, "404 Not Found", &json!({ "error": error })),
    };
    let head = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-store\r\nX-Accel-Buffering: no\r\nConnection: close\r\n{SAFE_HEADERS}\r\n"
    );
    if stream.write_all(head.as_bytes()).is_err() {
        return;
    }
    let (send, receive) = mpsc::channel();
    thread::spawn(move || {
        while let Ok(frame) = host::read_frame(&mut source) {
            if send.send(frame).is_err() {
                break;
            }
        }
    });
    loop {
        let message = match receive.recv_timeout(Duration::from_secs(15)) {
            Ok((b'O', data)) => format!("event: o\ndata: {}\n\n", base64(&data)),
            Ok((b'S', data)) if data.len() == 4 => {
                format!("event: s\ndata: {} {}\n\n", u16::from_be_bytes([data[0], data[1]]), u16::from_be_bytes([data[2], data[3]]))
            }
            Ok(_) => continue,
            Err(mpsc::RecvTimeoutError::Timeout) => ": still here\n\n".into(),
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                let _ = stream.write_all(b"event: end\ndata: ended\n\n");
                return;
            }
        };
        if stream.write_all(message.as_bytes()).is_err() {
            return;
        }
    }
}

fn handle(mut stream: TcpStream, token: &str, folder: &Path) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(20)));
    let Some(request) = read_request(&stream) else {
        return reply(&mut stream, "400 Bad Request", "text/plain", "", b"bad request");
    };
    let method = request.method.as_str();
    let path = request.path.as_str();

    // Opening the printed link: keep the token as a cookie and drop it from the address.
    if method == "GET" && path == "/" {
        if let Some(given) = request.query("t") {
            if same(given, token) {
                let cookie = format!("Set-Cookie: agya={token}; HttpOnly; SameSite=Strict; Path=/; Max-Age=31536000\r\nLocation: /\r\n");
                return reply(&mut stream, "303 See Other", "text/plain", &cookie, b"");
            }
        }
    }
    if method == "GET" {
        if let Some((_, kind, body)) = FILES.iter().find(|(p, _, _)| *p == path || (path == "/index.html" && *p == "/")) {
            let cache = if path == "/sw.js" || path == "/" { "Cache-Control: no-cache\r\n" } else { "" };
            return reply(&mut stream, "200 OK", kind, cache, body);
        }
    }
    if !path.starts_with("/api/") {
        return reply(&mut stream, "404 Not Found", "text/plain", "", b"not found");
    }
    if !request.cookie("agya").is_some_and(|given| same(given, token)) {
        return reply_json(&mut stream, "401 Unauthorized", &json!({ "error": "open the link that agya web printed" }));
    }
    // A page on another site cannot add this header without our permission.
    if method == "POST" && request.header("x-agya") != Some("1") {
        return reply_json(&mut stream, "403 Forbidden", &json!({ "error": "missing X-Agya header" }));
    }
    match (method, path) {
        ("GET", "/api/state") => {
            let sessions = serde_json::to_value(host::list()).unwrap_or_default();
            reply_json(&mut stream, "200 OK", &json!({ "sessions": sessions, "accounts": accounts(), "folder": folder.display().to_string() }))
        }
        ("GET", "/api/conversations") => {
            let name = request.query("account").map(str::to_string).or_else(|| {
                core::with_state(|s| s.preferred.clone().or_else(|| s.accounts.keys().next().cloned())).ok().flatten()
            });
            let result = name.ok_or("no account yet".to_string()).and_then(|n| core::conversation_list(&n));
            match result {
                Ok(list) => {
                    let list: Vec<Value> =
                        list.iter().map(|c| json!({ "id": c.id, "modified": c.modified, "size": c.size, "title": c.title })).collect();
                    reply_json(&mut stream, "200 OK", &Value::Array(list))
                }
                Err(error) => reply_json(&mut stream, "500 Internal Server Error", &json!({ "error": error })),
            }
        }
        ("GET", "/api/stream") => stream_session(&mut stream, request.query("id").unwrap_or_default()),
        ("POST", "/api/input") => {
            let id = request.query("id").unwrap_or_default();
            let sent = host::connect(id, b'T').and_then(|mut s| s.write_all(&host::frame(b'K', &request.body)).map_err(|e| e.to_string()));
            match sent {
                Ok(()) => reply_json(&mut stream, "200 OK", &json!({ "ok": true })),
                Err(error) => reply_json(&mut stream, "404 Not Found", &json!({ "error": error })),
            }
        }
        ("POST", "/api/resize") => {
            let id = request.query("id").unwrap_or_default();
            let number = |key| request.query(key).and_then(|v| v.parse::<u16>().ok()).unwrap_or(0);
            let size = [number("cols").to_be_bytes(), number("rows").to_be_bytes()].concat();
            let sent = host::connect(id, b'T').and_then(|mut s| s.write_all(&host::frame(b'Z', &size)).map_err(|e| e.to_string()));
            match sent {
                Ok(()) => reply_json(&mut stream, "200 OK", &json!({ "ok": true })),
                Err(error) => reply_json(&mut stream, "404 Not Found", &json!({ "error": error })),
            }
        }
        ("POST", "/api/open") => {
            let asked: Value = serde_json::from_slice(&request.body).unwrap_or_default();
            let account = asked["account"].as_str().unwrap_or_default();
            let mut args = Vec::new();
            if let Some(id) = asked["conversation"].as_str().filter(|id| !id.is_empty()) {
                if !core::valid_conversation_id(id) {
                    return reply_json(&mut stream, "400 Bad Request", &json!({ "error": "bad conversation ID" }));
                }
                args = vec!["--conversation".to_string(), id.to_string()];
            }
            match core::session_window(account, folder, &args) {
                Ok(()) => reply_json(&mut stream, "200 OK", &json!({ "ok": true })),
                Err(error) => reply_json(&mut stream, "400 Bad Request", &json!({ "error": error })),
            }
        }
        _ => reply_json(&mut stream, "404 Not Found", &json!({ "error": "not found" })),
    }
}

/// Tailscale gives each device an address in 100.64.0.0/10, reachable only inside your tailnet.
fn tailnet(address: &IpAddr) -> bool {
    matches!(address, IpAddr::V4(v4) if v4.octets()[0] == 100 && (64..128).contains(&v4.octets()[1]))
}

pub fn serve(addresses: &[IpAddr], port: u16, folder: PathBuf, new_token: bool) -> Res<i32> {
    let token = Arc::new(token(new_token)?);
    let mut listeners = Vec::new();
    let mut port = port;
    for address in addresses {
        let listener = TcpListener::bind(SocketAddr::new(*address, port)).map_err(|e| format!("could not listen on {address}:{port}: {e}"))?;
        port = listener.local_addr().map_err(|e| e.to_string())?.port();
        listeners.push((listener, *address));
    }
    println!("agya web is running. Open a link (it holds your secret token, so keep it private):\n");
    for address in addresses {
        let shown = if address.is_unspecified() || address.is_loopback() { "127.0.0.1".to_string() } else { address.to_string() };
        let shown = if shown.contains(':') { format!("[{shown}]") } else { shown };
        println!("  http://{shown}:{port}/?t={token}");
    }
    println!();
    for address in addresses.iter().filter(|a| !a.is_loopback()) {
        if tailnet(address) {
            println!("{address} is a Tailscale address: only devices in your tailnet can reach it.");
        } else {
            println!("Warning: other computers can reach {address}. The token still protects the page,");
            println!("but plain http is not encrypted; prefer a Tailscale address.");
        }
    }
    println!("Shows sessions started with agya (keys h or s, or agya session). Stop with Ctrl+C.");
    let open = Arc::new(AtomicUsize::new(0));
    let folder = Arc::new(folder);
    let mut threads = Vec::new();
    for (listener, _) in listeners {
        let (token, open, folder) = (token.clone(), open.clone(), folder.clone());
        threads.push(thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                if open.load(Ordering::SeqCst) >= MAX_CONNECTIONS {
                    continue;
                }
                open.fetch_add(1, Ordering::SeqCst);
                let (token, open, folder) = (token.clone(), open.clone(), folder.clone());
                thread::spawn(move || {
                    handle(stream, &token, &folder);
                    open.fetch_sub(1, Ordering::SeqCst);
                });
            }
        }));
    }
    for thread in threads {
        let _ = thread.join();
    }
    Ok(0)
}

#[cfg(test)]
mod tests {
    #[test]
    fn base64_matches_the_standard() {
        for (plain, coded) in [("", ""), ("f", "Zg=="), ("fo", "Zm8="), ("foo", "Zm9v"), ("foobar", "Zm9vYmFy"), ("\x1b[0m", "G1swbQ==")] {
            assert_eq!(super::base64(plain.as_bytes()), coded);
        }
    }
}
