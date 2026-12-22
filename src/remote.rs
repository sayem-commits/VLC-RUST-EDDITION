//! Remote control over HTTP. Speaks the same language as VLC's web interface, so that the
//! existing remote control apps work, and brings a page of its own for browsers.

use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{IpAddr, TcpListener, TcpStream, UdpSocket};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::*};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::Duration;

const PAGE: &str = include_str!("../assets/remote.html");

/// What a client wants. The player answers through `reply`.
pub struct Ask {
    pub kind: Kind,
    /// Parameters of the address, decoded.
    pub query: Vec<(String, String)>,
    pub reply: Sender<Answer>,
}
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    Status,
    Playlist,
    Art,
}
pub enum Answer {
    Json(Value),
    Bytes(Vec<u8>),
    None,
}

impl Ask {
    pub fn get(&self, k: &str) -> Option<&str> {
        self.query.iter().find(|q| q.0 == k).map(|q| q.1.as_str())
    }
}

/// Listens until it is dropped.
pub struct Server {
    stop: Arc<AtomicBool>,
    pub port: u16,
    pub asks: Receiver<Ask>,
}
impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Relaxed);
        // Wakes the thread that waits for connections.
        let _ = TcpStream::connect_timeout(&([127, 0, 0, 1], self.port).into(), Duration::from_millis(200));
    }
}

/// Addresses under which others can reach this computer.
pub fn addresses(port: u16) -> Vec<String> {
    let mut v = vec![];
    // No packet is sent: this only asks the system which way it would go.
    if let Ok(s) = UdpSocket::bind("0.0.0.0:0")
        && s.connect("192.0.2.1:9").is_ok()
        && let Ok(a) = s.local_addr()
        && !a.ip().is_loopback()
        && !a.ip().is_unspecified()
    {
        v.push(format!("http://{}:{port}", a.ip()));
    }
    v.push(format!("http://localhost:{port}"));
    v
}

impl Server {
    pub fn start(port: u16, password: String, wake: Arc<dyn Fn() + Send + Sync>) -> std::io::Result<Server> {
        if password.is_empty() {
            return Err(std::io::Error::other("a password is needed"));
        }
        let l = TcpListener::bind((IpAddr::from([0, 0, 0, 0]), port))?;
        let port = l.local_addr()?.port();
        let stop = Arc::<AtomicBool>::default();
        let (tx, rx) = channel();
        let s2 = stop.clone();
        std::thread::Builder::new().name("remote".into()).spawn(move || {
            let password = Arc::new(password);
            let busy = Arc::new(AtomicUsize::new(0));
            for c in l.incoming() {
                if s2.load(Relaxed) {
                    return;
                }
                let Ok(c) = c else { continue };
                if busy.load(Relaxed) >= 32 {
                    continue;
                }
                let (tx, wake, pw, busy) = (tx.clone(), wake.clone(), password.clone(), busy.clone());
                busy.fetch_add(1, Relaxed);
                let b2 = busy.clone();
                let r = std::thread::Builder::new().spawn(move || {
                    let _ = serve(c, &tx, &*wake, &pw);
                    busy.fetch_sub(1, Relaxed);
                });
                if r.is_err() {
                    b2.fetch_sub(1, Relaxed);
                }
            }
        })?;
        Ok(Server { stop, port, asks: rx })
    }
}

fn base64(s: &str) -> Option<Vec<u8>> {
    let mut out = vec![];
    let (mut acc, mut bits) = (0u32, 0);
    for c in s.bytes().filter(|c| *c != b'=') {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        acc = acc << 6 | v as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    Some(out)
}

/// Compares without telling through its duration how much was right.
fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0, |d, (x, y)| d | (x ^ y)) == 0
}

fn plus(s: &str) -> String {
    crate::engine::info::percent_decode(&s.replace('+', " "))
}

/// The parameters after the question mark. VLC's own clients send "+10" for "ten more".
fn query(s: &str) -> Vec<(String, String)> {
    s.split('&')
        .filter(|p| !p.is_empty())
        .map(|p| {
            let (k, v) = p.split_once('=').unwrap_or((p, ""));
            let v = match v.strip_prefix('+') {
                Some(r) if k == "val" => format!("+{}", plus(r)),
                _ => plus(v),
            };
            (plus(k), v)
        })
        .collect()
}

fn respond(c: &mut TcpStream, code: &str, kind: &str, extra: &str, body: &[u8]) -> std::io::Result<()> {
    let head = format!(
        "HTTP/1.1 {code}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nX-Frame-Options: DENY\r\nReferrer-Policy: no-referrer\r\n{extra}\r\n",
        body.len()
    );
    c.write_all(head.as_bytes())?;
    c.write_all(body)
}

fn serve(mut c: TcpStream, tx: &Sender<Ask>, wake: &(dyn Fn() + Send + Sync), password: &str) -> std::io::Result<()> {
    c.set_read_timeout(Some(Duration::from_secs(15)))?;
    c.set_write_timeout(Some(Duration::from_secs(15)))?;
    let mut r = BufReader::new(c.try_clone()?);
    loop {
        let mut line = String::new();
        if r.by_ref().take(16384).read_line(&mut line)? == 0 {
            return Ok(());
        }
        let mut parts = line.split_whitespace();
        let (method, target) = (parts.next().unwrap_or(""), parts.next().unwrap_or("/").to_string());
        let (method, http1) = (method.to_string(), parts.next() == Some("HTTP/1.0"));
        let (mut ok, mut foreign, mut close, mut length) = (false, false, http1, 0usize);
        for _ in 0..100 {
            let mut h = String::new();
            if r.by_ref().take(16384).read_line(&mut h)? == 0 || h.trim().is_empty() {
                break;
            }
            let Some((k, v)) = h.split_once(':') else { continue };
            let v = v.trim();
            match k.to_lowercase().as_str() {
                "authorization" => {
                    // Any user name will do; VLC leaves it empty.
                    let d = v.strip_prefix("Basic ").and_then(base64).unwrap_or_default();
                    ok = d.iter().position(|b| *b == b':').is_some_and(|i| same(&d[i + 1..], password.as_bytes()));
                }
                // Other websites must not press buttons here with the password the browser remembers.
                "sec-fetch-site" => foreign = !matches!(v, "same-origin" | "none"),
                "connection" => close |= v.eq_ignore_ascii_case("close"),
                "content-length" => length = v.parse().unwrap_or(0),
                _ => {}
            }
        }
        if length > 0 {
            std::io::copy(&mut r.by_ref().take(length.min(1 << 20) as u64), &mut std::io::sink())?;
        }
        if foreign {
            return respond(&mut c, "403 Forbidden", "text/plain", "", b"Not from another website");
        }
        if !ok {
            // Slows down guessing.
            std::thread::sleep(Duration::from_millis(300));
            respond(&mut c, "401 Unauthorized", "text/plain", "WWW-Authenticate: Basic realm=\"VLC Rust\"\r\nConnection: close\r\n", b"The password is wrong or missing")?;
            return Ok(());
        }
        if method != "GET" && method != "POST" {
            return respond(&mut c, "405 Method Not Allowed", "text/plain", "", b"");
        }
        let (path, q) = target.split_once('?').unwrap_or((&target, ""));
        let q = query(q);
        let ask = |kind: Kind, q: Vec<(String, String)>| {
            let (a, b) = channel();
            let _ = tx.send(Ask { kind, query: q, reply: a });
            wake();
            b.recv_timeout(Duration::from_secs(5)).unwrap_or(Answer::None)
        };
        let xml = "text/xml; charset=utf-8";
        let js = "application/json; charset=utf-8";
        match path {
            "/" | "/index.html" | "/mobile.html" => respond(&mut c, "200 OK", "text/html; charset=utf-8", "Content-Security-Policy: default-src 'self'; style-src 'unsafe-inline'; script-src 'unsafe-inline'; img-src 'self' data:\r\n", PAGE.as_bytes())?,
            "/requests/status.json" | "/requests/status.xml" | "/requests/playlist.json" | "/requests/playlist.xml" => {
                let list = path.contains("playlist");
                match ask(if list { Kind::Playlist } else { Kind::Status }, q) {
                    Answer::Json(v) if path.ends_with("json") => respond(&mut c, "200 OK", js, "", v.to_string().as_bytes())?,
                    Answer::Json(v) => respond(&mut c, "200 OK", xml, "", if list { list_xml(&v) } else { status_xml(&v) }.as_bytes())?,
                    _ => respond(&mut c, "503 Service Unavailable", "text/plain", "", b"The player does not answer")?,
                }
            }
            "/requests/browse.json" | "/requests/browse.xml" => {
                let dir = q.iter().find(|x| x.0 == "uri" || x.0 == "dir").map(|x| x.1.clone()).unwrap_or_default();
                let v = browse(&dir);
                if path.ends_with("json") {
                    respond(&mut c, "200 OK", js, "", v.to_string().as_bytes())?;
                } else {
                    let mut s = String::from("<?xml version=\"1.0\" encoding=\"utf-8\" standalone=\"yes\" ?>\n<root>\n");
                    for e in v["element"].as_array().into_iter().flatten() {
                        s += "<element";
                        for (k, v) in e.as_object().into_iter().flatten() {
                            s += &format!(" {k}=\"{}\"", esc(v));
                        }
                        s += "/>\n";
                    }
                    respond(&mut c, "200 OK", xml, "", (s + "</root>").as_bytes())?;
                }
            }
            "/art" => match ask(Kind::Art, q) {
                Answer::Bytes(b) => {
                    let kind = if b.starts_with(&[0x89, b'P']) { "image/png" } else { "image/jpeg" };
                    respond(&mut c, "200 OK", kind, "", &b)?;
                }
                _ => respond(&mut c, "404 Not Found", "text/plain", "", b"")?,
            },
            _ => respond(&mut c, "404 Not Found", "text/plain", "", b"There is no such page")?,
        }
        if close {
            return Ok(());
        }
    }
}

/// Folders and media in a folder.
fn browse(at: &str) -> Value {
    use crate::playlist::{is_media, is_playlist, natural, path_from_url, url_from_path};
    let dir = match path_from_url(at).filter(|p| !p.as_os_str().is_empty()) {
        Some(p) if at != "file://~" && p.is_dir() => p,
        _ => crate::settings::user_dir("videos"),
    };
    let mut out: Vec<(bool, String, Value)> = vec![];
    if let Some(p) = dir.parent() {
        out.push((true, String::new(), json!({"type": "dir", "name": "..", "path": p.to_string_lossy(), "uri": url_from_path(p)})));
    }
    for e in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
        let (p, n) = (e.path(), e.file_name().to_string_lossy().into_owned());
        let d = p.is_dir();
        if n.starts_with('.') || !(d || is_media(&p) || is_playlist(&p)) {
            continue;
        }
        let size = e.metadata().map(|m| m.len()).unwrap_or(0);
        out.push((d, n.clone(), json!({"type": if d { "dir" } else { "file" }, "name": n, "path": p.to_string_lossy(), "uri": url_from_path(&p), "size": size})));
    }
    out.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| natural(&a.1, &b.1)));
    json!({"element": out.into_iter().map(|x| x.2).collect::<Vec<_>>()})
}

fn esc(v: &Value) -> String {
    match v {
        Value::String(s) => crate::playlist::xml_escape(s),
        Value::Null => String::new(),
        v => v.to_string(),
    }
}

fn status_xml(v: &Value) -> String {
    fn put(s: &mut String, k: &str, v: &Value) {
        match v {
            Value::Object(o) => {
                *s += &format!("<{k}>");
                o.iter().for_each(|(k, v)| put(s, k, v));
                *s += &format!("</{k}>\n");
            }
            v => *s += &format!("<{k}>{}</{k}>\n", esc(v)),
        }
    }
    let mut s = String::from("<?xml version=\"1.0\" encoding=\"utf-8\" standalone=\"yes\" ?>\n<root>\n");
    for (k, x) in v.as_object().into_iter().flatten() {
        if k != "information" {
            // Names of XML elements cannot begin with a digit or hold spaces.
            put(&mut s, k, &if k == "audiofilters" || k == "equalizer" { json!({}) } else { x.clone() });
        }
    }
    s += "<information>\n";
    for (name, c) in v["information"]["category"].as_object().into_iter().flatten() {
        s += &format!("<category name=\"{}\">", crate::playlist::xml_escape(name));
        for (k, x) in c.as_object().into_iter().flatten() {
            s += &format!("<info name='{}'>{}</info>", crate::playlist::xml_escape(k), esc(x));
        }
        s += "</category>\n";
    }
    s + "</information>\n</root>"
}

fn list_xml(v: &Value) -> String {
    fn put(s: &mut String, v: &Value) {
        let tag = if v["type"] == "leaf" { "leaf" } else { "node" };
        *s += &format!("<{tag}");
        for (k, x) in v.as_object().into_iter().flatten().filter(|(k, _)| *k != "children" && *k != "type") {
            *s += &format!(" {k}=\"{}\"", esc(x));
        }
        *s += ">";
        v["children"].as_array().into_iter().flatten().for_each(|c| put(s, c));
        *s += &format!("</{tag}>\n");
    }
    let mut s = String::from("<?xml version=\"1.0\" encoding=\"utf-8\" standalone=\"yes\" ?>\n");
    put(&mut s, v);
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn get(port: u16, path: &str, extra: &str) -> String {
        let mut c = TcpStream::connect(("127.0.0.1", port)).unwrap();
        write!(c, "GET {path} HTTP/1.1\r\nHost: x\r\nConnection: close\r\n{extra}\r\n").unwrap();
        let mut s = String::new();
        c.read_to_string(&mut s).unwrap();
        s
    }

    #[test]
    fn asks_for_the_password_and_answers() {
        let s = Server::start(0, "geheim".into(), Arc::new(|| {})).unwrap();
        let port = s.port;
        // ":geheim"
        let auth = "Authorization: Basic OmdlaGVpbQ==\r\n";
        let t = std::thread::spawn(move || {
            let a = s.asks.recv().unwrap();
            assert_eq!(a.kind, Kind::Status);
            assert_eq!(a.get("command"), Some("seek"));
            assert_eq!(a.get("val"), Some("+10"));
            a.reply.send(Answer::Json(json!({"state": "playing", "information": {"category": {"meta": {"title": "a<b"}}}}))).unwrap();
            let a = s.asks.recv().unwrap();
            a.reply.send(Answer::Json(json!({"volume": 256}))).unwrap();
            s
        });
        assert!(get(port, "/", "").starts_with("HTTP/1.1 401"));
        assert!(get(port, "/", "Authorization: Basic Onh4\r\n").starts_with("HTTP/1.1 401"));
        assert!(get(port, "/", auth).contains("<html"));
        assert!(get(port, "/", &format!("{auth}Sec-Fetch-Site: cross-site\r\n")).starts_with("HTTP/1.1 403"));
        let x = get(port, "/requests/status.xml?command=seek&val=+10", auth);
        assert!(x.contains("<state>playing</state>") && x.contains("<info name='title'>a&lt;b</info>"), "{x}");
        assert!(get(port, "/requests/status.json", auth).ends_with("{\"volume\":256}"));
        assert!(get(port, "/../etc/passwd", auth).starts_with("HTTP/1.1 404"));
        drop(t.join().unwrap());
    }

    #[test]
    fn decoding() {
        assert_eq!(base64("OmdlaGVpbQ==").unwrap(), b":geheim");
        assert_eq!(query("command=in_play&input=file%3A%2F%2F%2Fa+b"), [("command".into(), "in_play".into()), ("input".into(), "file:///a b".into())]);
        assert_eq!(query("val=%2B5%25")[0].1, "+5%");
    }
}
