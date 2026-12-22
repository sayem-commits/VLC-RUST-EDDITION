//! Windows' own media controls: media keys, the buttons of headsets, and what the volume and lock
//! screens show. Everything here runs on a thread of its own, so that a slow answer from Windows never
//! holds up a picture.

use crate::app::playing::{Now, Press, Presser, State};
use crate::settings::Repeat;
use std::sync::mpsc::{Receiver, Sender, channel};
use windows::Foundation::{TimeSpan, TypedEventHandler};
use windows::Media::{
    AutoRepeatModeChangeRequestedEventArgs, MediaPlaybackAutoRepeatMode, MediaPlaybackStatus, MediaPlaybackType, PlaybackPositionChangeRequestedEventArgs, PlaybackRateChangeRequestedEventArgs, ShuffleEnabledChangeRequestedEventArgs, SystemMediaTransportControls, SystemMediaTransportControlsButton,
    SystemMediaTransportControlsButtonPressedEventArgs, SystemMediaTransportControlsTimelineProperties,
};
use windows::Storage::Streams::{IRandomAccessStream, RandomAccessStreamReference};
use windows::Win32::Foundation::{E_OUTOFMEMORY, HWND};
use windows::Win32::System::WinRT::{BSOS_DEFAULT, CreateRandomAccessStreamOverStream, ISystemMediaTransportControlsInterop};
use windows::Win32::UI::Shell::SHCreateMemStream;
use windows::core::{HSTRING, Ref, Result, factory};

/// What plays, and where it is.
pub type News = (Now, f64);

pub fn start(window: isize, press: Presser) -> Option<Sender<News>> {
    let (tx, rx) = channel();
    let run = move || {
        if let Err(e) = run(window, &rx, press) {
            log::warn!("the media controls of Windows cannot be used: {e}");
        }
    };
    std::thread::Builder::new().name("media controls".into()).spawn(run).ok()?;
    Some(tx)
}

fn run(window: isize, rx: &Receiver<News>, press: Presser) -> Result<()> {
    let s: SystemMediaTransportControls = unsafe { factory::<SystemMediaTransportControls, ISystemMediaTransportControlsInterop>()?.GetForWindow(HWND(window as *mut _))? };
    let p = press.clone();
    s.ButtonPressed(&TypedEventHandler::new(move |_, e: Ref<SystemMediaTransportControlsButtonPressedEventArgs>| {
        use SystemMediaTransportControlsButton as B;
        let Some(e) = e.as_ref() else { return Ok(()) };
        p(match e.Button()? {
            B::Play => Press::Play,
            B::Pause => Press::Pause,
            B::Stop => Press::Stop,
            B::Next => Press::Next,
            B::Previous => Press::Previous,
            B::Rewind => Press::Back,
            B::FastForward => Press::Ahead,
            _ => return Ok(()),
        });
        Ok(())
    }))?;
    let p = press.clone();
    s.PlaybackPositionChangeRequested(&TypedEventHandler::new(move |_, e: Ref<PlaybackPositionChangeRequestedEventArgs>| {
        if let Some(e) = e.as_ref() {
            p(Press::To(e.RequestedPlaybackPosition()?.Duration as f64 / 1e7));
        }
        Ok(())
    }))?;
    let p = press.clone();
    s.PlaybackRateChangeRequested(&TypedEventHandler::new(move |_, e: Ref<PlaybackRateChangeRequestedEventArgs>| {
        if let Some(e) = e.as_ref() {
            p(Press::Speed(e.RequestedPlaybackRate()?));
        }
        Ok(())
    }))?;
    let p = press.clone();
    s.ShuffleEnabledChangeRequested(&TypedEventHandler::new(move |_, e: Ref<ShuffleEnabledChangeRequestedEventArgs>| {
        if let Some(e) = e.as_ref() {
            p(Press::Shuffle(e.RequestedShuffleEnabled()?));
        }
        Ok(())
    }))?;
    s.AutoRepeatModeChangeRequested(&TypedEventHandler::new(move |_, e: Ref<AutoRepeatModeChangeRequestedEventArgs>| {
        if let Some(e) = e.as_ref() {
            press(Press::Repeat(match e.RequestedAutoRepeatMode()? {
                MediaPlaybackAutoRepeatMode::Track => Repeat::One,
                MediaPlaybackAutoRepeatMode::List => Repeat::All,
                _ => Repeat::Off,
            }));
        }
        Ok(())
    }))?;
    s.SetIsEnabled(false)?;
    let mut said = Now::default();
    while let Ok(mut m) = rx.recv() {
        // Only the newest matters.
        while let Ok(n) = rx.try_recv() {
            m = n;
        }
        if let Err(e) = tell(&s, &said, &m.0, m.1) {
            log::warn!("the media controls of Windows: {e}");
        }
        said = m.0;
    }
    Ok(())
}

fn span(secs: f64) -> TimeSpan {
    TimeSpan { Duration: (secs.max(0.0) * 1e7) as i64 }
}

fn tell(s: &SystemMediaTransportControls, old: &Now, new: &Now, at: f64) -> Result<()> {
    if new.state == State::Stopped {
        // Leaves the keys to other players.
        s.DisplayUpdater()?.ClearAll()?;
        s.SetPlaybackStatus(MediaPlaybackStatus::Closed)?;
        return s.SetIsEnabled(false);
    }
    s.SetIsEnabled(true)?;
    s.SetIsPlayEnabled(true)?;
    s.SetIsPauseEnabled(true)?;
    s.SetIsStopEnabled(true)?;
    s.SetIsPreviousEnabled(true)?;
    s.SetIsNextEnabled(new.next)?;
    s.SetIsRewindEnabled(new.seekable)?;
    s.SetIsFastForwardEnabled(new.seekable)?;
    s.SetPlaybackStatus(if new.state == State::Playing { MediaPlaybackStatus::Playing } else { MediaPlaybackStatus::Paused })?;
    s.SetPlaybackRate(new.speed)?;
    s.SetShuffleEnabled(new.shuffle)?;
    s.SetAutoRepeatMode(match new.repeat {
        Repeat::Off => MediaPlaybackAutoRepeatMode::None,
        Repeat::One => MediaPlaybackAutoRepeatMode::Track,
        Repeat::All => MediaPlaybackAutoRepeatMode::List,
    })?;
    if old.state == State::Stopped || (&old.title, &old.artist, &old.album, &old.cover, old.video) != (&new.title, &new.artist, &new.album, &new.cover, new.video) {
        let d = s.DisplayUpdater()?;
        d.ClearAll()?;
        if new.video {
            d.SetType(MediaPlaybackType::Video)?;
            let v = d.VideoProperties()?;
            v.SetTitle(&HSTRING::from(&new.title))?;
            v.SetSubtitle(&HSTRING::from(&new.artist))?;
        } else {
            d.SetType(MediaPlaybackType::Music)?;
            let m = d.MusicProperties()?;
            m.SetTitle(&HSTRING::from(&new.title))?;
            m.SetArtist(&HSTRING::from(&new.artist))?;
            m.SetAlbumTitle(&HSTRING::from(&new.album))?;
        }
        if let Some(c) = &new.cover {
            // The words are worth showing even if the picture is broken.
            match picture(c) {
                Ok(p) => d.SetThumbnail(&p)?,
                Err(e) => log::debug!("cover for Windows: {e}"),
            }
        }
        d.Update()?;
    }
    let t = SystemMediaTransportControlsTimelineProperties::new()?;
    if let Some(d) = new.duration {
        t.SetEndTime(span(d))?;
        t.SetPosition(span(at.min(d)))?;
        if new.seekable {
            t.SetMaxSeekTime(span(d))?;
        }
    }
    s.UpdateTimelineProperties(&t)
}

fn picture(file: &[u8]) -> Result<RandomAccessStreamReference> {
    let m = unsafe { SHCreateMemStream(Some(file)) }.ok_or(E_OUTOFMEMORY)?;
    let s: IRandomAccessStream = unsafe { CreateRandomAccessStreamOverStream(&m, BSOS_DEFAULT)? };
    RandomAccessStreamReference::CreateFromStream(&s)
}
