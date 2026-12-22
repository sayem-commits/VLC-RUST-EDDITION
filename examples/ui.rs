//! Draws the interface without a window and saves pictures of it.
//!
//! `ui OUT WxH SCALE [COMMAND...]` with commands such as `open:FILE`, `wait:1.5`, `key:Ctrl+K`,
//! `click:X,Y`, `move:X,Y`, `menu:X,Y`, `drag:X,Y,X,Y`, `wheel:2`, `text:abc`, `act:Preferences`,
//! `set:JSON`, `online` (saves settings and starts the remote control) and `shot:NAME`.

#[path = "../tests/common/desk.rs"]
mod desk;
#[path = "../tests/common/screen.rs"]
mod screen;

use egui::pos2;
use vlcr::app::actions::Action;

fn main() {
    vlcr::logging::init(if std::env::var_os("V").is_some() { log::LevelFilter::Debug } else { log::LevelFilter::Warn });
    let a: Vec<String> = std::env::args().skip(1).collect();
    let out = std::path::PathBuf::from(&a[0]);
    std::fs::create_dir_all(&out).unwrap();
    let (w, h) = a[1].split_once('x').unwrap();
    let ppp: f32 = a[2].parse().unwrap();
    let history = vlcr::app::history::History::load();
    let set = vlcr::settings::Settings::load();
    let mut d = desk::Desk::open(w.parse().unwrap(), h.parse().unwrap(), ppp, set, history).expect("OSMesa is needed");
    let nums = |s: &str| s.split(',').map(|x| x.trim().parse::<f32>().unwrap()).collect::<Vec<_>>();
    for c in &a[3..] {
        let (k, v) = c.split_once(':').unwrap_or((c, ""));
        match k {
            "open" => {
                d.app.open(&v.split('|').map(str::to_string).collect::<Vec<_>>());
                d.until("opening", |a| a.info.is_some() || a.error.is_some());
            }
            "queue" => d.app.enqueue(&[v.to_string()]),
            "wait" => d.run(v.parse().unwrap()),
            "key" => d.key(v),
            "text" => d.text(v),
            "paste" => d.paste(v),
            "act" => {
                d.app.act(Action::from_id(v).expect("no such action"));
                d.frames(2);
            }
            "click" | "move" | "menu" => {
                let n = nums(v);
                let p = pos2(n[0], n[1]);
                match k {
                    "click" => d.click(p),
                    "menu" => d.right_click(p),
                    _ => d.move_to(p),
                }
            }
            "drag" => {
                let n = nums(v);
                d.drag(pos2(n[0], n[1]), pos2(n[2], n[3]));
            }
            "wheel" => d.wheel(v.parse().unwrap()),
            "online" => d.app.offline = false,
            "set" => {
                let mut j = serde_json::to_value(&d.app.set).unwrap();
                fn merge(a: &mut serde_json::Value, b: serde_json::Value) {
                    match (a, b) {
                        (serde_json::Value::Object(a), serde_json::Value::Object(b)) => b.into_iter().for_each(|(k, v)| merge(a.entry(k).or_insert(serde_json::Value::Null), v)),
                        (a, b) => *a = b,
                    }
                }
                merge(&mut j, serde_json::from_str(v).unwrap());
                d.app.set = serde_json::from_value(j).unwrap();
                d.frames(3);
            }
            "shot" => {
                d.frames(2);
                d.save(&out.join(format!("{v}.png")));
            }
            "cost" => {
                let mut c = std::mem::take(&mut d.cost);
                c.sort();
                if !c.is_empty() {
                    println!("{} frames: median {:?}, 95 % {:?}, slowest {:?}", c.len(), c[c.len() / 2], c[c.len() * 95 / 100], c[c.len() - 1]);
                }
            }
            _ => panic!("unknown command {k}"),
        }
    }
}
