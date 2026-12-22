//! Media servers in the home network (UPnP, DLNA): finding them, and looking through what they have.

use crate::ff;
use crate::playlist::{Entry, xml_attr, xml_blocks, xml_escape, xml_text};
use std::collections::HashSet;
use std::net::{Ipv4Addr, SocketAddr, ToSocketAddrs, UdpSocket};
use std::time::{Duration, Instant};

const SERVICE: &str = "urn:schemas-upnp-org:service:ContentDirectory:1";

#[derive(Clone, Debug, PartialEq)]
pub struct Server {
    pub name: String,
    /// Where questions go.
    pub control: String,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    Folder,
    Video,
    Sound,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub id: String,
    pub kind: Kind,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub url: String,
    pub secs: Option<f64>,
}

impl Item {
    pub fn entry(&self) -> Entry {
        let mut e = Entry::new(self.url.clone());
        (e.title, e.artist, e.album, e.duration, e.listed) = (self.title.clone(), self.artist.clone(), self.album.clone(), self.secs, true);
        e
    }
}

/// Every network this computer is part of.
fn sockets() -> Vec<UdpSocket> {
    let name = std::env::var("COMPUTERNAME").or_else(|_| std::env::var("HOSTNAME")).unwrap_or_default();
    let mut own: Vec<Ipv4Addr> = (name.as_str(), 0).to_socket_addrs().into_iter().flatten().filter_map(|a| if let SocketAddr::V4(a) = a { Some(*a.ip()) } else { None }).collect();
    own.push(Ipv4Addr::UNSPECIFIED);
    own.sort();
    own.dedup();
    let v: Vec<UdpSocket> = own.into_iter().filter_map(|a| UdpSocket::bind((a, 0)).ok()).collect();
    for s in &v {
        let _ = s.set_multicast_ttl_v4(2);
        let _ = s.set_nonblocking(true);
    }
    v
}

/// Asks all servers to answer, and tells of each that does. Takes a few seconds.
pub fn find(found: &(dyn Fn(Server) + Sync)) {
    // Tests have a server of their own.
    let all = std::env::var("VLC_RUST_SSDP").unwrap_or_else(|_| "239.255.255.250:1900".into());
    let ask = "M-SEARCH * HTTP/1.1\r\nHOST: 239.255.255.250:1900\r\nMAN: \"ssdp:discover\"\r\nMX: 2\r\nST: urn:schemas-upnp-org:device:MediaServer:1\r\n\r\n";
    let socks = sockets();
    let mut seen: HashSet<String> = HashSet::new();
    let begun = Instant::now();
    let mut asked = 0;
    std::thread::scope(|scope| {
        while begun.elapsed() < Duration::from_secs(4) {
            // Such messages get lost now and then.
            if asked < 3 && begun.elapsed() >= Duration::from_millis(700) * asked {
                socks.iter().for_each(|s| _ = s.send_to(ask.as_bytes(), &all));
                asked += 1;
            }
            let mut b = [0; 4096];
            for s in &socks {
                while let Ok((n, _)) = s.recv_from(&mut b) {
                    let text = String::from_utf8_lossy(&b[..n]);
                    let at = text.lines().find_map(|l| l.split_once(':').filter(|(k, _)| k.trim().eq_ignore_ascii_case("location")).map(|(_, v)| v.trim().to_string()));
                    let Some(at) = at.filter(|a| a.starts_with("http://") && seen.insert(a.clone())) else { continue };
                    // One that hangs must not keep the others waiting.
                    scope.spawn(move || {
                        if let Some(s) = describe(&at) {
                            found(s);
                        }
                    });
                }
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    });
}

/// The address of `path` on the server of `base`.
fn beside(base: &str, path: &str) -> String {
    if path.starts_with("http://") {
        return path.to_string();
    }
    let host = base.match_indices('/').nth(2).map_or(base, |(i, _)| &base[..i]);
    format!("{host}/{}", path.trim_start_matches('/'))
}

fn describe(at: &str) -> Option<Server> {
    let d = ff::fetch(at, &[], 1 << 20, Duration::from_secs(5)).ok()?;
    let x = String::from_utf8_lossy(&d);
    let base = xml_text(&x, "URLBase").unwrap_or_else(|| at.to_string());
    let s = xml_blocks(&x, "service").into_iter().find(|s| xml_text(s, "serviceType").is_some_and(|t| t.contains("ContentDirectory")))?;
    Some(Server { name: xml_text(&x, "friendlyName").unwrap_or_else(|| "Media server".into()), control: beside(&base, &xml_text(s, "controlURL")?) })
}

/// Whole elements, from the opening tag to the closing one. `xml_blocks` leaves both out.
fn elements<'a>(x: &'a str, tag: &str) -> Vec<&'a str> {
    let start = x.as_ptr() as usize;
    let mut v = vec![];
    for b in xml_blocks(x, tag) {
        let at = b.as_ptr() as usize - start;
        if let Some(i) = x[..at].rfind(&format!("<{tag}")) {
            v.push(&x[i..at + b.len() + tag.len() + 3]);
        }
    }
    v
}

fn seconds(s: &str) -> Option<f64> {
    s.split(':').try_fold(0.0, |a, p| p.trim().parse::<f64>().ok().map(|p| a * 60.0 + p)).filter(|s| *s > 0.0)
}

/// Folders first, then what can be played.
fn read(didl: &str) -> Vec<Item> {
    let mut v = vec![];
    for tag in ["container", "item"] {
        for e in elements(didl, tag) {
            let title = xml_text(e, "dc:title").unwrap_or_else(|| "?".into());
            let id = xml_attr(e, tag, "id").unwrap_or_default();
            let mut i = Item { id, kind: Kind::Folder, title, artist: String::new(), album: String::new(), url: String::new(), secs: None };
            if tag == "item" {
                let class = xml_text(e, "upnp:class").unwrap_or_default().to_lowercase();
                // An item may come in several forms, and with pictures of itself.
                let forms: Vec<(String, &str)> = elements(e, "res").into_iter().map(|r| (xml_attr(r, "res", "protocolInfo").unwrap_or_default().to_lowercase(), r)).collect();
                let of = |what: &str| forms.iter().find(|f| f.0.contains(what)).map(|f| f.1);
                let (kind, form) = match (of(":video/"), of(":audio/")) {
                    (Some(r), _) => (Kind::Video, r),
                    (None, Some(r)) => (Kind::Sound, r),
                    _ if class.contains("videoitem") || class.contains("audioitem") => match forms.first() {
                        Some(f) => (if class.contains("video") { Kind::Video } else { Kind::Sound }, f.1),
                        None => continue,
                    },
                    _ => continue,
                };
                i.kind = kind;
                i.url = xml_text(form, "res").unwrap_or_default();
                i.secs = xml_attr(form, "res", "duration").and_then(|d| seconds(&d));
                i.artist = xml_text(e, "upnp:artist").or_else(|| xml_text(e, "dc:creator")).unwrap_or_default();
                i.album = xml_text(e, "upnp:album").unwrap_or_default();
                if !i.url.starts_with("http") {
                    continue;
                }
            }
            v.push(i);
        }
    }
    v
}

/// What a folder of a server holds. The outermost one is called "0".
pub fn browse(s: &Server, id: &str) -> Result<Vec<Item>, String> {
    let mut all = vec![];
    let mut from = 0;
    loop {
        let body = format!(
            "<?xml version=\"1.0\" encoding=\"utf-8\"?><s:Envelope xmlns:s=\"http://schemas.xmlsoap.org/soap/envelope/\" s:encodingStyle=\"http://schemas.xmlsoap.org/soap/encoding/\"><s:Body><u:Browse xmlns:u=\"{SERVICE}\"><ObjectID>{}</ObjectID><BrowseFlag>BrowseDirectChildren</BrowseFlag><Filter>*</Filter><StartingIndex>{from}</StartingIndex><RequestedCount>500</RequestedCount><SortCriteria></SortCriteria></u:Browse></s:Body></s:Envelope>",
            xml_escape(id)
        );
        let o = [
            ("method".to_string(), "POST".to_string()),
            ("headers".into(), format!("Content-Type: text/xml; charset=\"utf-8\"\r\nSOAPACTION: \"{SERVICE}#Browse\"\r\n")),
            ("post_data".into(), body.bytes().map(|b| format!("{b:02x}")).collect()),
        ];
        let d = ff::fetch(&s.control, &o, 64 << 20, Duration::from_secs(15)).map_err(|e| format!("“{}” does not answer: {e}", s.name))?;
        let x = String::from_utf8_lossy(&d);
        let list = xml_text(&x, "Result").unwrap_or_default();
        let n = |t: &str| xml_text(&x, t).and_then(|n| n.parse::<usize>().ok()).unwrap_or(0);
        let (got, total) = (n("NumberReturned"), n("TotalMatches"));
        all.extend(read(&list));
        from += got;
        if got == 0 || from >= total || all.len() > 20_000 {
            return Ok(all);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_what_servers_say() {
        let didl = r#"<DIDL-Lite xmlns:dc="x" xmlns:upnp="y"><container id="64" parentID="0" childCount="2"><dc:title>Films &amp; more</dc:title><upnp:class>object.container.storageFolder</upnp:class></container>
            <item id="64$1" parentID="64"><dc:title>The Lake</dc:title><upnp:class>object.item.videoItem</upnp:class>
              <res protocolInfo="http-get:*:image/jpeg:DLNA.ORG_PN=JPEG_TN">http://1.2.3.4/thumb.jpg</res>
              <res size="5" duration="1:02:03.500" protocolInfo="http-get:*:video/x-matroska:*">http://1.2.3.4:8200/MediaItems/1.mkv?a=1&amp;b=2</res></item>
            <item id="65"><dc:title>Song</dc:title><upnp:artist>Someone</upnp:artist><upnp:album>Album</upnp:album><upnp:class>object.item.audioItem.musicTrack</upnp:class><res duration="0:03:20" protocolInfo="http-get:*:audio/flac:*">http://1.2.3.4/2.flac</res></item>
            <item id="66"><dc:title>Photo</dc:title><upnp:class>object.item.imageItem.photo</upnp:class><res protocolInfo="http-get:*:image/jpeg:*">http://1.2.3.4/3.jpg</res></item></DIDL-Lite>"#;
        let v = read(didl);
        assert_eq!(v.iter().map(|i| (i.id.as_str(), i.kind, i.title.as_str())).collect::<Vec<_>>(), [("64", Kind::Folder, "Films & more"), ("64$1", Kind::Video, "The Lake"), ("65", Kind::Sound, "Song")]);
        assert_eq!((v[1].url.as_str(), v[1].secs), ("http://1.2.3.4:8200/MediaItems/1.mkv?a=1&b=2", Some(3723.5)));
        assert_eq!((v[2].artist.as_str(), v[2].album.as_str(), v[2].secs), ("Someone", "Album", Some(200.0)));
        assert_eq!(beside("http://1.2.3.4:8200/rootDesc.xml", "/ctl/ContentDir"), "http://1.2.3.4:8200/ctl/ContentDir");
        assert_eq!(beside("http://1.2.3.4:8200", "ctl"), "http://1.2.3.4:8200/ctl");
        assert!(read("").is_empty() && read("<item").is_empty());
    }
}
