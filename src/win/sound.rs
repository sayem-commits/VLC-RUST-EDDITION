//! Sound through the audio service of Windows (WASAPI).
//!
//! Usually the device is shared: Windows mixes our sound with that of other programs, at a rate of its
//! own choosing. Used exclusively, the device gets our samples bit for bit, at the rate of the source.

use crate::audio::dsp::MAX_CH;
use crate::audio::pcm::{Kind, Packer, STEREO, SURROUND_71, rate_plans, speaker_plans, usual_speakers};
use crate::audio::{DeviceInfo, Renderer, Request, Sink};
use crate::ff::Coded;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::*};
use std::sync::mpsc::{Sender, channel};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{CloseHandle, E_INVALIDARG, HANDLE, PROPERTYKEY, WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows::Win32::Media::Audio::{
    AUDCLNT_E_BUFFER_SIZE_ERROR, AUDCLNT_E_BUFFER_SIZE_NOT_ALIGNED, AUDCLNT_E_DEVICE_IN_USE, AUDCLNT_E_DEVICE_INVALIDATED, AUDCLNT_E_ENDPOINT_CREATE_FAILED, AUDCLNT_E_EXCLUSIVE_MODE_NOT_ALLOWED, AUDCLNT_E_INVALID_DEVICE_PERIOD, AUDCLNT_E_SERVICE_NOT_RUNNING,
    AUDCLNT_E_UNSUPPORTED_FORMAT, AUDCLNT_SHAREMODE_EXCLUSIVE, AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM, AUDCLNT_STREAMFLAGS_EVENTCALLBACK, AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, DEVICE_STATE, DEVICE_STATE_ACTIVE, EDataFlow, ERole,
    IAudioClient, IAudioClock, IAudioRenderClient, IMMDevice, IMMDeviceEnumerator, IMMNotificationClient, IMMNotificationClient_Impl, MMDeviceEnumerator, WAVEFORMATEX, WAVEFORMATEXTENSIBLE, WAVEFORMATEXTENSIBLE_0, eMultimedia, eRender,
};
use windows::Win32::Media::KernelStreaming::{
    KSDATAFORMAT_SUBTYPE_IEC61937_DOLBY_DIGITAL, KSDATAFORMAT_SUBTYPE_IEC61937_DOLBY_DIGITAL_PLUS, KSDATAFORMAT_SUBTYPE_IEC61937_DOLBY_MLP, KSDATAFORMAT_SUBTYPE_IEC61937_DTS, KSDATAFORMAT_SUBTYPE_IEC61937_DTS_HD, KSDATAFORMAT_SUBTYPE_PCM, WAVE_FORMAT_EXTENSIBLE,
};
use windows::Win32::Media::Multimedia::KSDATAFORMAT_SUBTYPE_IEEE_FLOAT;
use windows::Win32::System::Com::{CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, STGM_READ};
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows::Win32::System::Threading::{AvRevertMmThreadCharacteristics, AvSetMmThreadCharacteristicsW, CreateEventW, SetEvent, WaitForMultipleObjects};
use windows::core::{Error, GUID, HRESULT, HSTRING, PCWSTR, PWSTR, Result, implement, w};

/// How much sound waits in Windows when the device is shared. More than its usual 20 ms, so that a busy
/// computer does not interrupt the sound; what is changed is still heard at once.
const SHARED_BUFFER: i64 = 400_000;
/// The same for a device of our own, which takes turns with two buffers of this length.
const OWN_BUFFER: i64 = 300_000;

const E_NOTFOUND: HRESULT = HRESULT(0x80070490_u32 as i32);
const NAME: PROPERTYKEY = PROPERTYKEY { fmtid: GUID::from_u128(0xa45c254e_df1c_4efd_8020_67d146a850e0), pid: 14 };

// ---------------------------------------------------------------- what Windows wants to have closed

/// Has to live as long as anything from COM is in use on this thread.
struct Com(bool);
impl Com {
    fn new() -> Com {
        Com(unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok())
    }
}
impl Drop for Com {
    fn drop(&mut self) {
        if self.0 {
            unsafe { CoUninitialize() };
        }
    }
}

struct Event(HANDLE);
unsafe impl Send for Event {}
unsafe impl Sync for Event {}
impl Event {
    fn new() -> Result<Event> {
        unsafe { CreateEventW(None, false, false, None) }.map(Event)
    }
    fn set(&self) {
        let _ = unsafe { SetEvent(self.0) };
    }
}
impl Drop for Event {
    fn drop(&mut self) {
        let _ = unsafe { CloseHandle(self.0) };
    }
}

/// Puts this thread before everything that can wait, for as long as it exists.
struct Urgent(Option<HANDLE>);
impl Urgent {
    fn new() -> Urgent {
        let mut n = 0;
        let h = unsafe { AvSetMmThreadCharacteristicsW(w!("Pro Audio"), &mut n) };
        Urgent(h.inspect_err(|e| log::warn!("the sound gets no priority: {e}")).ok())
    }
}
impl Drop for Urgent {
    fn drop(&mut self) {
        if let Some(h) = self.0 {
            let _ = unsafe { AvRevertMmThreadCharacteristics(h) };
        }
    }
}

// ---------------------------------------------------------------- devices

fn list() -> Result<IMMDeviceEnumerator> {
    unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
}

fn own(s: PWSTR) -> String {
    let r = unsafe { s.to_string() }.unwrap_or_default();
    unsafe { CoTaskMemFree(Some(s.0.cast())) };
    r
}

fn id_of(d: &IMMDevice) -> Result<String> {
    unsafe { d.GetId() }.map(own)
}

fn name_of(d: &IMMDevice) -> String {
    let n = unsafe { d.OpenPropertyStore(STGM_READ).and_then(|s| s.GetValue(&NAME)) }.map(|v| v.to_string()).unwrap_or_default();
    if n.is_empty() { "Sound device".into() } else { n }
}

/// The device the user chose, or the default one while that is not there.
fn find(l: &IMMDeviceEnumerator, wish: Option<&str>) -> Result<IMMDevice> {
    if let Some(id) = wish {
        match unsafe { l.GetDevice(&HSTRING::from(id)) } {
            Ok(d) if unsafe { d.GetState() } == Ok(DEVICE_STATE_ACTIVE) => return Ok(d),
            _ => log::warn!("sound device {id} is not there, using the default one"),
        }
    }
    unsafe { l.GetDefaultAudioEndpoint(eRender, eMultimedia) }
}

pub fn target(wish: Option<&str>) -> Option<String> {
    let _com = Com::new();
    list().and_then(|l| find(&l, wish)).and_then(|d| id_of(&d)).ok()
}

pub fn devices() -> Vec<DeviceInfo> {
    let _com = Com::new();
    let all = || -> Result<Vec<DeviceInfo>> {
        let all = unsafe { list()?.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)? };
        let mut v = vec![];
        for i in 0..unsafe { all.GetCount()? } {
            let d = unsafe { all.Item(i)? };
            v.push(DeviceInfo { id: id_of(&d)?, name: name_of(&d) });
        }
        Ok(v)
    };
    let mut v = all().inspect_err(|e| log::warn!("cannot list the sound devices: {e}")).unwrap_or_default();
    v.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    v
}

#[implement(IMMNotificationClient)]
struct Listener {
    tell: Box<dyn Fn() + Send + Sync>,
}

impl IMMNotificationClient_Impl for Listener_Impl {
    fn OnDeviceStateChanged(&self, _: &PCWSTR, _: DEVICE_STATE) -> Result<()> {
        (self.tell)();
        Ok(())
    }
    fn OnDeviceAdded(&self, _: &PCWSTR) -> Result<()> {
        (self.tell)();
        Ok(())
    }
    fn OnDeviceRemoved(&self, _: &PCWSTR) -> Result<()> {
        (self.tell)();
        Ok(())
    }
    fn OnDefaultDeviceChanged(&self, flow: EDataFlow, role: ERole, _: &PCWSTR) -> Result<()> {
        if flow == eRender && role == eMultimedia {
            (self.tell)();
        }
        Ok(())
    }
    fn OnPropertyValueChanged(&self, _: &PCWSTR, _: &PROPERTYKEY) -> Result<()> {
        Ok(())
    }
}

/// Tells when a device comes or goes, or when another one becomes the default.
pub struct Watch {
    list: IMMDeviceEnumerator,
    me: IMMNotificationClient,
    _com: Com,
}

impl Watch {
    pub fn new(tell: impl Fn() + Send + Sync + 'static) -> Option<Watch> {
        let com = Com::new();
        let me: IMMNotificationClient = Listener { tell: Box::new(tell) }.into();
        let start = || -> Result<IMMDeviceEnumerator> {
            let l = list()?;
            unsafe { l.RegisterEndpointNotificationCallback(&me)? };
            Ok(l)
        };
        let list = start().inspect_err(|e| log::warn!("changes of the sound devices go unnoticed: {e}")).ok()?;
        Some(Watch { list, me, _com: com })
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        let _ = unsafe { self.list.UnregisterEndpointNotificationCallback(&self.me) };
    }
}

// ---------------------------------------------------------------- formats

#[derive(Clone, Copy, Debug, PartialEq)]
struct Form {
    rate: u32,
    speakers: u32,
    kind: Kind,
    /// For sound that the other end decodes: its kind, real rate and number of channels.
    coded: Option<(Coded, u32, usize)>,
}

/// A format as Windows wants it, with what is added for compressed sound.
#[repr(C, packed)]
struct Wave {
    ext: WAVEFORMATEXTENSIBLE,
    rate: u32,
    channels: u32,
    bytes_per_second: u32,
}
impl Wave {
    fn ptr(&self) -> *const WAVEFORMATEX {
        (self as *const Wave).cast()
    }
}

impl Form {
    fn channels(&self) -> usize {
        self.speakers.count_ones() as usize
    }
    fn block(&self) -> usize {
        self.channels() * self.kind.bytes()
    }
    fn wave(&self) -> Wave {
        let sub = match (self.coded, self.kind) {
            (Some((Coded::Ac3, ..)), _) => KSDATAFORMAT_SUBTYPE_IEC61937_DOLBY_DIGITAL,
            (Some((Coded::Dts, ..)), _) => KSDATAFORMAT_SUBTYPE_IEC61937_DTS,
            (Some((Coded::Eac3, ..)), _) => KSDATAFORMAT_SUBTYPE_IEC61937_DOLBY_DIGITAL_PLUS,
            (Some((Coded::TrueHd, ..)), _) => KSDATAFORMAT_SUBTYPE_IEC61937_DOLBY_MLP,
            (Some((Coded::DtsHd, ..)), _) => KSDATAFORMAT_SUBTYPE_IEC61937_DTS_HD,
            (None, Kind::F32) => KSDATAFORMAT_SUBTYPE_IEEE_FLOAT,
            (None, _) => KSDATAFORMAT_SUBTYPE_PCM,
        };
        let more = if self.coded.is_some() { size_of::<Wave>() } else { size_of::<WAVEFORMATEXTENSIBLE>() } - size_of::<WAVEFORMATEX>();
        let ext = WAVEFORMATEXTENSIBLE {
            Format: WAVEFORMATEX {
                wFormatTag: WAVE_FORMAT_EXTENSIBLE as u16,
                nChannels: self.channels() as u16,
                nSamplesPerSec: self.rate,
                nAvgBytesPerSec: self.rate * self.block() as u32,
                nBlockAlign: self.block() as u16,
                wBitsPerSample: self.kind.bytes() as u16 * 8,
                cbSize: more as u16,
            },
            Samples: WAVEFORMATEXTENSIBLE_0 { wValidBitsPerSample: self.kind.bits() },
            dwChannelMask: self.speakers,
            SubFormat: sub,
        };
        let (_, rate, channels) = self.coded.unwrap_or((Coded::Ac3, 0, 0));
        Wave { ext, rate, channels: channels as u32, bytes_per_second: 0 }
    }
}

/// What Windows mixes in: rate, number of channels and speakers.
fn mix_of(d: &IMMDevice) -> Result<(u32, usize, u32)> {
    unsafe {
        let c: IAudioClient = d.Activate(CLSCTX_ALL, None)?;
        let p = c.GetMixFormat()?;
        let w = p.read_unaligned();
        let mask = if w.wFormatTag as u32 == WAVE_FORMAT_EXTENSIBLE && w.cbSize as usize >= size_of::<WAVEFORMATEXTENSIBLE>() - size_of::<WAVEFORMATEX>() {
            p.cast::<WAVEFORMATEXTENSIBLE>().read_unaligned().dwChannelMask
        } else {
            0
        };
        CoTaskMemFree(Some(p.cast()));
        let n = w.nChannels as usize;
        let mask = if mask.count_ones() as usize == n { mask } else { usual_speakers(n) };
        Ok((w.nSamplesPerSec, n, mask))
    }
}

// ---------------------------------------------------------------- one opened device

struct Client {
    client: IAudioClient,
    render: IAudioRenderClient,
    clock: IAudioClock,
    /// How far the clock counts in a second.
    hz: u64,
    /// Goes off when the device wants more.
    event: Event,
    form: Form,
    exclusive: bool,
    /// Size of the buffer.
    frames: u32,
    /// Frames handed over so far.
    written: u64,
    pack: Packer,
    mix: Vec<f32>,
}

impl Client {
    /// With `convert` Windows brings our sound into the form it mixes in, if it is another one.
    fn shared(d: &IMMDevice, form: Form, convert: bool) -> Result<Client> {
        let mut flags = AUDCLNT_STREAMFLAGS_EVENTCALLBACK;
        if convert {
            flags |= AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
        }
        unsafe {
            let c: IAudioClient = d.Activate(CLSCTX_ALL, None)?;
            c.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, SHARED_BUFFER, 0, form.wave().ptr(), None)?;
            Client::ready(c, form, false)
        }
    }

    fn exclusive(d: &IMMDevice, form: Form) -> Result<Client> {
        let wave = form.wave();
        let mut usual = 0;
        let new = || unsafe { d.Activate::<IAudioClient>(CLSCTX_ALL, None) };
        unsafe { new()?.GetDevicePeriod(Some(&mut usual), None)? };
        let usual = usual.max(10_000);
        let long = (OWN_BUFFER + usual - 1) / usual * usual;
        let mut last = Error::from(E_INVALIDARG);
        for period in [long, usual] {
            // Both lengths have to be the same: the device takes turns with two such buffers.
            let open = |p: i64| unsafe {
                let c = new()?;
                let r = c.Initialize(AUDCLNT_SHAREMODE_EXCLUSIVE, AUDCLNT_STREAMFLAGS_EVENTCALLBACK, p, p, wave.ptr(), None);
                Ok::<_, Error>((c, r))
            };
            let (mut c, mut r) = open(period)?;
            if r.as_ref().is_err_and(|e| e.code() == AUDCLNT_E_BUFFER_SIZE_NOT_ALIGNED) {
                // It has said which length would fit instead.
                let n = unsafe { c.GetBufferSize()? };
                drop(c);
                (c, r) = open((n as f64 * 1e7 / form.rate as f64 + 0.5) as i64)?;
            }
            match r {
                Ok(()) => return unsafe { Client::ready(c, form, true) },
                Err(e) if [E_INVALIDARG, AUDCLNT_E_BUFFER_SIZE_ERROR, AUDCLNT_E_INVALID_DEVICE_PERIOD, AUDCLNT_E_BUFFER_SIZE_NOT_ALIGNED].contains(&e.code()) => last = e,
                Err(e) => return Err(e),
            }
        }
        Err(last)
    }

    unsafe fn ready(client: IAudioClient, form: Form, exclusive: bool) -> Result<Client> {
        unsafe {
            let event = Event::new()?;
            client.SetEventHandle(event.0)?;
            let frames = client.GetBufferSize()?;
            let render = client.GetService()?;
            let clock: IAudioClock = client.GetService()?;
            let hz = clock.GetFrequency()?.max(1);
            Ok(Client { client, render, clock, hz, event, form, exclusive, frames, written: 0, pack: Packer::new(form.kind), mix: vec![] })
        }
    }

    /// Seconds until the next frame we hand over will be heard.
    fn delay(&self) -> f64 {
        let (mut at, mut when, mut now, mut hz) = (0u64, 0u64, 0i64, 0i64);
        unsafe {
            if self.clock.GetPosition(&mut at, Some(&mut when)).is_err() || QueryPerformanceCounter(&mut now).is_err() || QueryPerformanceFrequency(&mut hz).is_err() {
                return self.frames as f64 / self.form.rate as f64;
            }
        }
        let waiting = self.written as f64 / self.form.rate as f64 - at as f64 / self.hz as f64;
        // The position is a little old already. Before the start it has no time at all.
        let age = if when == 0 { 0.0 } else { now as f64 / hz.max(1) as f64 - when as f64 / 1e7 };
        (waiting - age.clamp(0.0, 0.1)).clamp(0.0, 2.0)
    }

    /// Gives the device what it has room for. True if there was nothing left to play.
    fn feed(&mut self, r: &mut Renderer) -> Result<bool> {
        let waiting = unsafe { self.client.GetCurrentPadding()? };
        if !self.exclusive {
            let dry = waiting == 0 && self.written > 0;
            self.hand_over(r, self.frames - waiting.min(self.frames))?;
            return Ok(dry);
        }
        // Whole buffers change hands here, and two of them may wait.
        if waiting >= self.frames * 2 {
            return Ok(false);
        }
        let started = self.written > 0;
        let dry = started && self.delay() <= 0.0;
        self.hand_over(r, self.frames)?;
        if started && waiting < self.frames {
            // Behind, and Windows would not ask a second time. Fails if the other buffer is in use.
            let _ = self.hand_over(r, self.frames);
        }
        Ok(dry)
    }

    fn hand_over(&mut self, r: &mut Renderer, n: u32) -> Result<()> {
        if n == 0 {
            return Ok(());
        }
        self.mix.clear();
        self.mix.resize(n as usize * self.form.channels(), 0.0);
        unsafe {
            let p = self.render.GetBuffer(n)?;
            let delay = self.delay();
            r.render(&mut self.mix, delay);
            self.pack.pack(&self.mix, std::slice::from_raw_parts_mut(p, n as usize * self.form.block()));
            self.render.ReleaseBuffer(n, 0)?;
        }
        self.written += n as u64;
        Ok(())
    }
}

// ---------------------------------------------------------------- the thread that keeps it going

struct Orders {
    event: Event,
    quit: AtomicBool,
    idle: AtomicBool,
}

/// A device that is playing. Dropping it fades the sound out and lets go of the device.
pub struct Stream {
    pub id: String,
    orders: Arc<Orders>,
    thread: Option<JoinHandle<()>>,
}

impl Stream {
    pub fn idle(&self, on: bool) {
        self.orders.idle.store(on, Release);
        self.orders.event.set();
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        self.orders.quit.store(true, Release);
        self.orders.event.set();
        let Some(t) = self.thread.take() else { return };
        // A driver that hangs must not take the player with it.
        let t0 = Instant::now();
        while !t.is_finished() {
            if t0.elapsed() > Duration::from_secs(2) {
                log::warn!("the sound device does not close");
                return;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        let _ = t.join();
    }
}

pub fn open(req: &Request) -> std::result::Result<(Arc<Sink>, Stream), String> {
    let orders = Event::new().map_err(|e| explain(&e))?;
    let orders = Arc::new(Orders { event: orders, quit: AtomicBool::new(false), idle: AtomicBool::new(false) });
    let (tx, rx) = channel();
    let (o, r) = (orders.clone(), req.clone());
    let thread = std::thread::Builder::new().name("audio".into()).spawn(move || run(&r, &o, tx)).map_err(|e| e.to_string())?;
    match rx.recv_timeout(Duration::from_secs(10)) {
        Ok(Ok((sink, id))) => Ok((sink, Stream { id, orders, thread: Some(thread) })),
        Ok(Err(e)) => Err(e),
        Err(_) => {
            orders.quit.store(true, Release);
            Err("the device does not answer".into())
        }
    }
}

type Opened = std::result::Result<(Arc<Sink>, String), String>;

fn run(req: &Request, orders: &Orders, reply: Sender<Opened>) {
    let _com = Com::new();
    let (dev, mut c, sink, id) = match start(req) {
        Ok(v) => v,
        Err(e) => {
            let _ = reply.send(Err(e));
            return;
        }
    };
    let mut r = Renderer::new(sink.clone());
    if reply.send(Ok((sink.clone(), id))).is_err() {
        return;
    }
    let _urgent = Urgent::new();
    loop {
        if let Err(e) = play(&mut c, &mut r, &sink, orders) {
            // Unplugged, switched off or set up differently. The player opens it again.
            log::info!("the sound device stopped: {}", explain(&e));
            return sink.fail();
        }
        let rest = || {
            while !orders.quit.load(Acquire) && orders.idle.load(Acquire) {
                wait(&[orders.event.0], 1000);
            }
            !orders.quit.load(Acquire)
        };
        if !c.exclusive {
            if !rest() {
                return;
            }
            continue;
        }
        // Others may have the device during the break.
        let form = c.form;
        drop(c);
        if !rest() {
            return;
        }
        c = match Client::exclusive(&dev, form) {
            Ok(c) => c,
            Err(e) => {
                log::info!("the sound device is taken: {}", explain(&e));
                return sink.fail();
            }
        };
    }
}

/// Which one of them went off, if any did in time.
fn wait(h: &[HANDLE], ms: u32) -> Option<usize> {
    let r = unsafe { WaitForMultipleObjects(h, false, ms) };
    if r == WAIT_TIMEOUT { None } else { r.0.checked_sub(WAIT_OBJECT_0.0).map(|i| i as usize).filter(|i| *i < h.len()) }
}

/// Plays until it is told to stop or to rest.
fn play(c: &mut Client, r: &mut Renderer, sink: &Sink, orders: &Orders) -> Result<()> {
    // It must not start with nothing in it.
    c.feed(r)?;
    unsafe { c.client.Start()? };
    let mut end: Option<Instant> = None;
    let mut deaf = 0;
    loop {
        match wait(&[orders.event.0, c.event.0], 500) {
            Some(1) => {
                deaf = 0;
                if c.feed(r)? && !r.is_silent() {
                    sink.underruns.fetch_add(1, Relaxed);
                }
            }
            Some(_) => {}
            None => {
                deaf += 1;
                // Fails if the device is gone.
                unsafe { c.client.GetCurrentPadding()? };
                if deaf > 3 {
                    return Err(AUDCLNT_E_DEVICE_INVALIDATED.into());
                }
            }
        }
        if orders.idle.load(Acquire) && !orders.quit.load(Acquire) {
            break;
        }
        if orders.quit.load(Acquire) && end.is_none() {
            // A sound that stops within a wave would crack.
            sink.set_paused(true);
            let rest = if r.is_silent() { 0.0 } else { c.frames as f64 * 2.0 / c.form.rate as f64 + 0.01 };
            end = Some(Instant::now() + Duration::from_secs_f64(rest));
        }
        if end.is_some_and(|t| Instant::now() >= t) {
            break;
        }
    }
    unsafe { c.client.Stop() }
}

/// Opens the device the way it was asked for, or the closest that works.
fn start(req: &Request) -> std::result::Result<(IMMDevice, Client, Arc<Sink>, String), String> {
    let said = |e: Error| explain(&e);
    let dev = find(&list().map_err(said)?, req.device.as_deref()).map_err(said)?;
    let id = id_of(&dev).map_err(said)?;
    let name = name_of(&dev);
    let (rate, channels, speakers) = mix_of(&dev).map_err(said)?;
    let mut note = None;
    let mut c = None;
    if let Some(coded) = req.coded {
        // Eight channels only mean more room here.
        let form = Form { rate: req.source_rate, speakers: if req.source_channels > 2 { SURROUND_71 } else { STEREO }, kind: Kind::I16, coded: Some(coded) };
        c = Some(Client::exclusive(&dev, form).map_err(said)?);
    } else if req.exclusive {
        match own_way(&dev, req, rate, speakers) {
            Ok(x) => c = Some(x),
            Err(e) => {
                log::warn!("{name} cannot be used exclusively: {e}");
                note = Some(format!("Exclusive mode is not possible: {}", explain(&e)));
            }
        }
    }
    let c = match c {
        Some(c) => c,
        None => {
            let want = match req.channels {
                0 if channels > MAX_CH => SURROUND_71,
                0 => speakers,
                n => usual_speakers(n),
            };
            let form = Form { rate, speakers: want, kind: Kind::F32, coded: None };
            let plain = if want == speakers { Client::shared(&dev, form, false) } else { Err(AUDCLNT_E_UNSUPPORTED_FORMAT.into()) };
            plain.or_else(|e| if e.code() == AUDCLNT_E_UNSUPPORTED_FORMAT { Client::shared(&dev, form, true) } else { Err(e) }).map_err(said)?
        }
    };
    let f = c.form;
    let how = match f.coded {
        Some((k, ..)) => format!("{} for the receiver", k.name()),
        None => format!("{} bit{}", f.kind.bits(), if c.exclusive { ", exclusive" } else { "" }),
    };
    log::info!("audio: {name}, {} Hz, {} channels, {how}, {} frames at a time", f.rate, f.channels(), c.frames);
    let sink = Sink::for_device(f.rate, f.speakers, name, how, note, f.coded.map(|k| k.0));
    Ok((dev, c, sink, id))
}

fn own_way(d: &IMMDevice, req: &Request, rate: u32, speakers: u32) -> Result<Client> {
    let ask: IAudioClient = unsafe { d.Activate(CLSCTX_ALL, None)? };
    let source = if req.source_speakers != 0 { req.source_speakers } else { usual_speakers(req.source_channels) };
    let mut last = Error::from(AUDCLNT_E_UNSUPPORTED_FORMAT);
    for speakers in speaker_plans(req.channels, source, speakers) {
        for rate in rate_plans(req.source_rate, rate) {
            for kind in Kind::WHOLE.into_iter().chain([Kind::F32]) {
                let form = Form { rate, speakers, kind, coded: None };
                let r = unsafe { ask.IsFormatSupported(AUDCLNT_SHAREMODE_EXCLUSIVE, form.wave().ptr(), None) };
                if r.0 != 0 {
                    if [AUDCLNT_E_EXCLUSIVE_MODE_NOT_ALLOWED, AUDCLNT_E_DEVICE_INVALIDATED, AUDCLNT_E_SERVICE_NOT_RUNNING].contains(&r) {
                        return Err(r.into());
                    }
                    continue;
                }
                match Client::exclusive(d, form) {
                    Ok(c) => return Ok(c),
                    Err(e) if [AUDCLNT_E_DEVICE_IN_USE, AUDCLNT_E_EXCLUSIVE_MODE_NOT_ALLOWED, AUDCLNT_E_DEVICE_INVALIDATED].contains(&e.code()) => return Err(e),
                    // Some drivers promise more than they keep.
                    Err(e) => last = e,
                }
            }
        }
    }
    Err(last)
}

fn explain(e: &Error) -> String {
    match e.code() {
        E_NOTFOUND => "there is no sound device".into(),
        AUDCLNT_E_DEVICE_IN_USE => "another program has the sound device to itself".into(),
        AUDCLNT_E_EXCLUSIVE_MODE_NOT_ALLOWED => "it is switched off in the properties of the device in Windows".into(),
        AUDCLNT_E_UNSUPPORTED_FORMAT => "the device takes none of our formats".into(),
        AUDCLNT_E_SERVICE_NOT_RUNNING => "the audio service of Windows is not running".into(),
        AUDCLNT_E_DEVICE_INVALIDATED => "the sound device is gone or was set up differently".into(),
        AUDCLNT_E_ENDPOINT_CREATE_FAILED => "the sound device cannot be started".into(),
        c => format!("{} ({:08X})", e.message().trim_end_matches(['.', '\r', '\n']), c.0),
    }
}
