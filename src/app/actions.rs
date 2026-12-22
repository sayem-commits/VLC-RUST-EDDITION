//! Everything that can be done with a key, from a menu or from the command palette.

use egui::{Key, Modifiers};
use std::collections::{BTreeMap, HashMap};

macro_rules! actions {
    ($($group:literal { $($id:ident $label:literal [$($key:literal),*]),+ $(,)? })+) => {
        #[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
        pub enum Action { $($($id),+),+ }
        impl Action {
            pub const ALL: &'static [Action] = &[$($(Action::$id),+),+];
            pub fn id(self) -> &'static str {
                match self { $($(Action::$id => stringify!($id)),+),+ }
            }
            pub fn label(self) -> &'static str {
                match self { $($(Action::$id => $label),+),+ }
            }
            pub fn group(self) -> &'static str {
                match self { $($(Action::$id => $group),+),+ }
            }
            pub fn default_keys(self) -> &'static [&'static str] {
                match self { $($(Action::$id => &[$($key),*]),+),+ }
            }
        }
    };
}

// The defaults are VLC's, plus the arrow keys and digits that newer players use.
actions! {
    "Playback" {
        PlayPause "Play or pause" ["Space"],
        Stop "Stop" ["S"],
        Previous "Previous" ["P"],
        Next "Next" ["N"],
        BackVeryShort "Jump back a little" ["Shift+Left"],
        ForwardVeryShort "Jump forward a little" ["Shift+Right"],
        BackShort "Jump back" ["Left", "Alt+Left"],
        ForwardShort "Jump forward" ["Right", "Alt+Right"],
        BackMedium "Jump back further" ["Ctrl+Left"],
        ForwardMedium "Jump forward further" ["Ctrl+Right"],
        BackLong "Jump back a long way" ["Ctrl+Alt+Left"],
        ForwardLong "Jump forward a long way" ["Ctrl+Alt+Right"],
        ToStart "Back to the beginning" ["Home"],
        JumpTo "Go to a specific time" ["Ctrl+T"],
        NextFrame "Next frame" ["E"],
        PreviousFrame "Previous frame" ["Shift+E"],
        Faster "Faster" ["Plus"],
        Slower "Slower" ["Minus"],
        FasterFine "Slightly faster" ["CloseBracket"],
        SlowerFine "Slightly slower" ["OpenBracket"],
        NormalSpeed "Normal speed" ["Equals"],
        LoopAb "Repeat a section (A–B)" ["Shift+L"],
        Repeat "Repeat mode" ["L"],
        Shuffle "Shuffle" ["R"],
        NextChapter "Next chapter" ["Shift+N"],
        PreviousChapter "Previous chapter" ["Shift+P"],
        AddBookmark "Bookmark this moment" ["Ctrl+Shift+B"],
        Record "Record" ["Shift+R"],
    }
    "Audio" {
        VolumeUp "Volume up" ["Up", "Ctrl+Up"],
        VolumeDown "Volume down" ["Down", "Ctrl+Down"],
        Mute "Mute" ["M"],
        AudioTrack "Next audio track" ["B"],
        AudioDevice "Next audio device" ["Shift+A"],
        AudioLater "Play the sound later" ["K"],
        AudioEarlier "Play the sound earlier" ["J"],
        Visualizer "Next visualisation" [],
    }
    "Video" {
        Fullscreen "Full screen" ["F", "F11"],
        LeaveFullscreen "Leave full screen or go back" ["Escape"],
        AspectRatio "Next aspect ratio" ["A"],
        Crop "Next crop" ["C"],
        ZoomIn "Zoom in" ["Z"],
        ZoomOut "Zoom out" ["Shift+Z"],
        ZoomReset "Fit to the window" ["O"],
        Rotate "Rotate" ["Ctrl+Shift+R"],
        Deinterlace "Deinterlace on or off" ["D"],
        DeinterlaceMode "Next deinterlace mode" ["Shift+D"],
        Snapshot "Take a snapshot" ["Shift+S"],
        SnapshotCopy "Copy the picture" ["Ctrl+Shift+C"],
        MiniPlayer "Mini player" ["Ctrl+Shift+M"],
        AlwaysOnTop "Always on top" ["Ctrl+Shift+T"],
        LookAround "360° view" [],
    }
    "Subtitles" {
        SubtitleTrack "Next subtitle track" ["V"],
        SubtitlesOnOff "Subtitles on or off" ["Shift+V"],
        SubtitlesLater "Show subtitles later" ["H"],
        SubtitlesEarlier "Show subtitles earlier" ["G"],
        SubtitlesHeard "Sync: I hear the line now" ["Shift+H"],
        SubtitlesSeen "Sync: I see the line now" ["Shift+J"],
        SubtitlesReset "Reset subtitle timing" ["Ctrl+Shift+G"],
        SubtitlesBigger "Larger subtitles" ["Alt+Up"],
        SubtitlesSmaller "Smaller subtitles" ["Alt+Down"],
        AddSubtitles "Add a subtitle file" [],
    }
    "Media" {
        OpenFile "Open files" ["Ctrl+O"],
        OpenFolder "Open a folder" ["Ctrl+F"],
        OpenStream "Open a network stream" ["Ctrl+N"],
        OpenDevice "Open a disc or capture device" ["Ctrl+D"],
        OpenClipboard "Open an address from the clipboard" [],
        SavePlaylist "Save the queue as a playlist" ["Ctrl+Y"],
        Convert "Convert or save" ["Ctrl+R"],
        ShowInFolder "Show the file in its folder" [],
        Quit "Quit" ["Ctrl+Q"],
    }
    "Window" {
        CommandPalette "Search all commands" ["Ctrl+K"],
        Home "Home" ["Ctrl+H"],
        Queue "Queue" ["Ctrl+L"],
        SoundPanel "Sound effects" ["Ctrl+E"],
        PicturePanel "Picture effects" ["Ctrl+Shift+E"],
        SubtitlePanel "Subtitles and timing" ["Ctrl+Shift+S"],
        ChapterPanel "Chapters and bookmarks" ["Ctrl+B"],
        InfoPanel "Media information" ["Ctrl+I", "Ctrl+J"],
        Statistics "Statistics over the picture" ["I"],
        Messages "Messages" ["Ctrl+M"],
        Preferences "Settings" ["Ctrl+P", "Ctrl+Comma"],
        Shortcuts "Keyboard shortcuts" ["F1", "Questionmark"],
        About "About" ["Shift+F1"],
    }
}

impl Action {
    pub fn from_id(s: &str) -> Option<Action> {
        Action::ALL.iter().copied().find(|a| a.id() == s)
    }
    /// Whether holding the key down does it again and again.
    pub fn repeats(self) -> bool {
        use Action::*;
        matches!(
            self,
            BackVeryShort | ForwardVeryShort | BackShort | ForwardShort | BackMedium | ForwardMedium | BackLong | ForwardLong | NextFrame | PreviousFrame | Faster
                | Slower | FasterFine | SlowerFine | VolumeUp | VolumeDown | AudioLater | AudioEarlier | SubtitlesLater | SubtitlesEarlier | ZoomIn | ZoomOut
                | SubtitlesBigger | SubtitlesSmaller
        )
    }
}

pub type Combo = (Modifiers, Key);

/// Reads "Ctrl+Shift+A". Ctrl stands for the command key on a Mac.
pub fn parse(s: &str) -> Option<Combo> {
    let mut m = Modifiers::NONE;
    let mut key = None;
    for p in s.split('+').map(str::trim) {
        match p {
            "Ctrl" => m |= Modifiers::COMMAND,
            "Shift" => m |= Modifiers::SHIFT,
            "Alt" => m |= Modifiers::ALT,
            k => key = Some(Key::from_name(k)?),
        }
    }
    Some((m, key?))
}

pub fn write(m: Modifiers, k: Key) -> String {
    let mut s = String::new();
    for (on, n) in [(m.command || m.ctrl, "Ctrl+"), (m.alt, "Alt+"), (m.shift, "Shift+")] {
        if on {
            s += n;
        }
    }
    s + k.name()
}

/// As shown to the user.
pub fn pretty(s: &str) -> String {
    let Some((m, k)) = parse(s) else { return s.to_string() };
    let mut v = vec![];
    for (on, n) in [(m.command, if cfg!(target_os = "macos") { "⌘" } else { "Ctrl" }), (m.alt, "Alt"), (m.shift, "Shift")] {
        if on {
            v.push(n.to_string());
        }
    }
    v.push(match k {
        Key::ArrowLeft => "←".into(),
        Key::ArrowRight => "→".into(),
        Key::ArrowUp => "↑".into(),
        Key::ArrowDown => "↓".into(),
        Key::Escape => "Esc".into(),
        k => k.symbol_or_name().to_string(),
    });
    v.join("+")
}

#[derive(Default)]
pub struct Keys {
    map: HashMap<(bool, bool, bool, Key), Action>,
    first: HashMap<Action, String>,
}

impl Keys {
    /// `own` replaces the default keys of the actions it names.
    pub fn new(own: &BTreeMap<String, Vec<String>>) -> Keys {
        let mut k = Keys::default();
        // The user's keys go first, so that they win over defaults of other actions.
        for a in Action::ALL.iter().filter(|a| own.contains_key(a.id())).chain(Action::ALL.iter().filter(|a| !own.contains_key(a.id()))) {
            for s in keys_of(own, *a) {
                let Some((m, key)) = parse(&s) else { continue };
                let c = (m.command, m.shift, m.alt, key);
                if let std::collections::hash_map::Entry::Vacant(e) = k.map.entry(c) {
                    e.insert(*a);
                    k.first.entry(*a).or_insert_with(|| pretty(&s));
                }
            }
        }
        k
    }
    pub fn find(&self, m: Modifiers, key: Key) -> Option<Action> {
        let cmd = m.command || m.ctrl;
        self.map.get(&(cmd, m.shift, m.alt, key)).copied().or_else(|| {
            // Signs such as + and ? need Shift on many keyboards.
            let sign = matches!(key, Key::Plus | Key::Minus | Key::Equals | Key::Questionmark | Key::OpenBracket | Key::CloseBracket | Key::Comma | Key::Slash | Key::Colon | Key::Semicolon | Key::Period);
            if sign && m.shift { self.map.get(&(cmd, false, m.alt, key)).copied() } else { None }
        })
    }
    /// The main key of an action, for menus and tooltips.
    pub fn hint(&self, a: Action) -> &str {
        self.first.get(&a).map_or("", |s| s)
    }
}

pub fn keys_of(own: &BTreeMap<String, Vec<String>>, a: Action) -> Vec<String> {
    own.get(a.id()).cloned().unwrap_or_else(|| a.default_keys().iter().map(|s| s.to_string()).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_valid_and_unique() {
        let mut seen = HashMap::new();
        for a in Action::ALL {
            assert_eq!(Action::from_id(a.id()), Some(*a));
            for k in a.default_keys() {
                let c = parse(k).unwrap_or_else(|| panic!("{k} of {a:?} is not a key"));
                assert_eq!(parse(&write(c.0, c.1)), Some(c));
                if let Some(b) = seen.insert(c, a) {
                    panic!("{k} is used by {a:?} and {b:?}");
                }
            }
        }
    }

    #[test]
    fn own_keys_win() {
        let own = BTreeMap::from([("Mute".to_string(), vec!["Space".to_string()])]);
        let k = Keys::new(&own);
        assert_eq!(k.find(Modifiers::NONE, Key::Space), Some(Action::Mute));
        assert_eq!(k.find(Modifiers::NONE, Key::M), None);
        let shift = Modifiers::SHIFT;
        assert_eq!(k.find(shift, Key::Plus), Some(Action::Faster));
        assert_eq!(k.find(shift, Key::S), Some(Action::Snapshot));
        assert_eq!(k.hint(Action::Mute), "Space");
    }
}
