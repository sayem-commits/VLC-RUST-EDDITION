//! Damaged files must never crash the player or leave it hanging.

mod common;
use common::*;
use std::sync::Arc;
use vlcr::settings::SubStyle;
use vlcr::subtitle;
use vlcr::subtitle::render::{Renderer, Source, View};

struct Rng(u32);
impl Rng {
    fn next(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        self.0 as usize % n.max(1)
    }
}

#[test]
fn videos() {
    let files = [
        make("dam.mkv", &Spec { secs: 2.0, ..Default::default() }),
        make("dam.mp4", &Spec { secs: 2.0, audio: Some("ac3"), ..Default::default() }.with_float()),
        make("dam.ts", &Spec { secs: 2.0, video: Some("mpeg2video"), audio: Some("ac3"), ..Default::default() }.with_float()),
        make("dam.avi", &Spec { secs: 2.0, ..Default::default() }),
        make("dam.wav", &Spec { secs: 2.0, video: None, ..Default::default() }),
    ];
    let mut rng = Rng(20261222);
    let mut r = Rig::new("damaged");
    r.p.set_speed(6.0);
    for f in &files {
        let good = std::fs::read(f).unwrap();
        for round in 0..6 {
            let mut d = good.clone();
            for _ in 0..d.len() / [2000, 300, 50][round % 3] {
                let i = 600 + rng.next(d.len() - 600);
                d[i] = rng.next(256) as u8;
            }
            if round > 2 {
                let i = 600 + rng.next(d.len() - 600);
                let n = rng.next(20000).min(d.len() - i);
                d.drain(i..i + n);
            }
            std::fs::write(f, &d).unwrap();
            r.events.clear();
            r.open(f);
            let done = r.run(8.0, |r| r.ended() || r.events.iter().any(|e| matches!(e, vlcr::engine::Event::Failed(_))));
            assert!(done, "{} hangs in round {round} at {} of {:?}", f.display(), r.p.position(), r.p.duration());
        }
    }
}

#[test]
fn subtitles_and_playlists() {
    let ass = "[Script Info]\nPlayResX: 640\nPlayResY: 360\n[V4+ Styles]\nFormat: Name, Fontname, Fontsize, PrimaryColour, OutlineColour, Bold, Outline, Shadow, Alignment, MarginL, MarginR, MarginV\nStyle: Default,Arial,30,&H00FFFFFF,&H00000000,0,2,1,2,10,10,20\nStyle: Big,Inter,60,&H0000FFFF,&H00000000,1,3,2,5,0,0,0\n[Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\nDialogue: 0,0:00:00.00,0:00:09.00,Default,,0,0,0,,{\\an8\\frx30\\fry20\\frz-15\\blur2}Turned {\\t(0,1000,\\fscx200\\1c&H0000FF&)}and growing\\Nline two\nDialogue: 1,0:00:00.00,0:00:09.00,Big,,0,0,0,,{\\pos(320,180)\\p1}m 0 0 l 100 0 100 100 b 50 150 0 100 0 50{\\p0}\nDialogue: 2,0:00:00.00,0:00:09.00,Default,,0,0,0,,{\\move(0,0,640,360)\\k50}Ka{\\kf50}ra{\\ko50}o{\\clip(m 0 0 l 300 0 300 300)}ke\nDialogue: 3,0:00:00.00,0:00:09.00,Default,,0,0,0,Banner;10;1;50,বাংলা عربي עברית\n";
    let srt = "1\n00:00:00,000 --> 00:00:09,000\n<i>One</i> <font color=\"#ff0000\">two</font> {\\an5}three\n\n2\n00:00:01,000 --> 00:00:08,000\nবাংলা\n";
    let lists = [("x.m3u8", "#EXTM3U\n#EXTINF:12,Artist - Song\nsong.mp3\n#EXTVLCOPT:http-user-agent=x\nhttp://host/a\n"), ("x.xspf", "<playlist><trackList><track><location>file:///a%20b.mp3</location><title>T &amp; x</title></track></trackList></playlist>"), ("x.cue", "FILE \"a.wav\" WAVE\n TRACK 01 AUDIO\n  TITLE \"One\"\n  INDEX 01 00:00:00\n TRACK 02 AUDIO\n  INDEX 01 03:10:22\n"), ("x.pls", "[playlist]\nFile1=http://a/b\nTitle1=x\nNumberOfEntries=1\n")];
    let mut rng = Rng(7);
    let mut r = Renderer::new(false);
    let view = View { area: (320, 180), picture: [0.0, 0.0, 320.0, 180.0], storage: (640, 360), style: SubStyle::default() };
    let odd: &[&str] = &["\\", "{", "}", "(", ")", ",", "-", "99999999999", "\\t(", "\\pos(1e38,-1e38)", "\\fscx0", "\\fs-5", "\\fs100000", "\\frz1e30", "\u{0}", "\u{202E}", "👩‍👩‍👧‍👦", "\\p1", "\\blur1e9", "\\bord1e6", "\\k", "NaN", "inf", ":", "\n", "%"];
    for round in 0..400 {
        for (name, text) in [("d.ass", ass), ("d.srt", srt)] {
            let mut c: Vec<char> = text.chars().collect();
            for _ in 0..1 + round / 20 {
                let i = rng.next(c.len());
                match rng.next(3) {
                    0 => {
                        c.remove(i);
                    }
                    1 => {
                        let o = odd[rng.next(odd.len())];
                        c.splice(i..i, o.chars());
                    }
                    _ => c[i] = c[rng.next(c.len())],
                }
            }
            let p = dir().join(name);
            std::fs::write(&p, c.iter().collect::<String>()).unwrap();
            for t in subtitle::load_file(&p, "").unwrap_or_default() {
                for at in [0.0, 0.7, 3.0] {
                    let src = Source { header: t.header.clone(), styled: t.styled, canvas: t.canvas, events: t.active_at(at), top: false };
                    for i in r.render(&[src], [at; 2], &view) {
                        assert!(i.rgba.len() == (i.size.0 * i.size.1 * 4) as usize && i.size.0 <= 8192 && i.size.1 <= 8192, "{:?}", i.size);
                        assert!(i.rect.iter().all(|v| v.is_finite()));
                    }
                }
            }
        }
        for (name, text) in lists {
            let mut c: Vec<char> = text.chars().collect();
            for _ in 0..1 + round / 20 {
                let i = rng.next(c.len());
                if rng.next(2) == 0 {
                    c[i] = c[rng.next(c.len())];
                } else {
                    c.splice(i..i, odd[rng.next(odd.len())].chars());
                }
            }
            let p = dir().join(name);
            std::fs::write(&p, c.iter().collect::<String>()).unwrap();
            let _ = vlcr::playlist::load(&p);
        }
    }
    let _ = Arc::new(());
}
