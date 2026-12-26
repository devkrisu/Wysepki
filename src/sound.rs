//! Dźwięk w panelu: urządzenia, głośność i mikser aplikacji.

use crate::*;
use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::Mutex;
use std::time::Duration;
use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Media::Audio::Endpoints::*;
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::Shell::PropertiesSystem::*;
use windows::Win32::UI::Shell::*;

#[derive(Clone, PartialEq)]
pub struct Device {
    pub id: String,
    pub name: String,
    pub default: bool,
}

/// Jeden wiersz miksera: wszystkie sesje tego samego programu razem.
#[derive(Clone, PartialEq)]
pub struct Session {
    pub key: String,
    pub name: String,
    pub icon: String,
    pub vol: f32,
    pub mute: bool,
}

#[derive(Clone, PartialEq, Default)]
pub struct Snapshot {
    pub outputs: Vec<Device>,
    pub inputs: Vec<Device>,
    pub vol: f32,
    pub mute: bool,
    /// None = brak mikrofonu, Some(true) = wyciszony
    pub mic: Option<bool>,
    pub sessions: Vec<Session>,
}

pub enum Cmd {
    Volume(f32),
    Mute(bool),
    MicMute(bool),
    Output(String),
    Input(String),
    AppVolume(String, f32),
    AppMute(String, bool),
}

pub static STATE: Mutex<Option<Snapshot>> = Mutex::new(None);
/// Numer najnowszego wątku; zmieniany i sprawdzany tylko pod blokadą STATE.
static GENERATION: AtomicU32 = AtomicU32::new(0);

const SYSTEM: &str = "system";

/// Wątek żyje tak długo, jak zwrócony Sender, czyli dopóki panel jest otwarty.
pub fn start() -> Sender<Cmd> {
    let (tx, rx) = channel();
    let me = {
        let _s = STATE.lock().unwrap();
        GENERATION.fetch_add(1, Relaxed) + 1
    };
    let _ = std::thread::Builder::new().stack_size(256 * 1024).spawn(move || {
        com_init(true);
        work(&rx, me);
        let mut s = STATE.lock().unwrap();
        // Panel mógł już zostać otwarty ponownie: wtedy STATE należy do nowego wątku.
        if GENERATION.load(Relaxed) == me {
            *s = None;
        }
        drop(s);
        // Wątek powstaje przy każdym otwarciu panelu, więc musi po sobie posprzątać.
        unsafe { CoUninitialize() };
    });
    tx
}

fn work(rx: &Receiver<Cmd>, me: u32) {
    let mut a = Audio::default();
    publish(a.read(), me);
    loop {
        let first = match rx.recv_timeout(Duration::from_millis(400)) {
            Ok(c) => Some(c),
            Err(RecvTimeoutError::Timeout) => None,
            Err(_) => return,
        };
        let mut todo = vec![];
        for c in first.into_iter().chain(rx.try_iter()) {
            enqueue(&mut todo, c);
        }
        for c in &todo {
            // Błąd (np. właśnie odłączone urządzenie) pokaże się jako brak zmiany w STATE.
            let _ = a.run(c);
        }
        publish(a.read(), me);
    }
}

fn publish(new: Snapshot, me: u32) {
    let mut s = STATE.lock().unwrap();
    if GENERATION.load(Relaxed) != me || s.as_ref() == Some(&new) {
        return;
    }
    *s = Some(new);
    drop(s);
    post(M_SOUND, 0, 0);
}

/// Przeciąganie suwaka zasypuje kolejkę, a liczy się tylko ostatnia wartość.
fn enqueue(todo: &mut Vec<Cmd>, c: Cmd) {
    // Nie sięgamy przed zmianę urządzenia, bo tamte polecenia dotyczą poprzedniego.
    let from = todo.iter().rposition(|x| matches!(x, Cmd::Output(_) | Cmd::Input(_))).map_or(0, |i| i + 1);
    let same = |x: &Cmd| match (x, &c) {
        (Cmd::Volume(_), Cmd::Volume(_)) | (Cmd::Mute(_), Cmd::Mute(_)) | (Cmd::MicMute(_), Cmd::MicMute(_)) => true,
        (Cmd::AppVolume(a, _), Cmd::AppVolume(b, _)) | (Cmd::AppMute(a, _), Cmd::AppMute(b, _)) => a == b,
        _ => false,
    };
    if let Some(i) = todo[from..].iter().position(same) {
        todo.remove(from + i);
    }
    todo.push(c);
}

/// Nieudokumentowany interfejs, którym ustawienia Windows zmieniają domyślne urządzenie.
#[repr(transparent)]
#[derive(Clone)]
struct IPolicyConfig(IUnknown);

#[repr(C)]
struct PolicyVtbl {
    base: IUnknown_Vtbl,
    /// GetMixFormat, GetDeviceFormat, ResetDeviceFormat, SetDeviceFormat, GetProcessingPeriod,
    /// SetProcessingPeriod, GetShareMode, SetShareMode, GetPropertyValue, SetPropertyValue
    unused: [usize; 10],
    set_default: unsafe extern "system" fn(*mut c_void, PCWSTR, ERole) -> HRESULT,
}

unsafe impl Interface for IPolicyConfig {
    type Vtable = PolicyVtbl;
    const IID: GUID = GUID::from_u128(0xf8679f50_850a_41cf_9c72_430f290290c8);
}

fn set_default(id: &str) -> Result<()> {
    unsafe {
        let clsid = GUID::from_u128(0x870af99c_171d_4f9e_af0d_e63df40c2bc9);
        let p: IPolicyConfig = CoCreateInstance(&clsid, None, CLSCTX_ALL)?;
        let id = HSTRING::from(id);
        // Urządzenie do rozmów zostaje takie, jakie ktoś sobie wybrał osobno.
        for role in [eConsole, eMultimedia] {
            (p.vtable().set_default)(p.as_raw(), PCWSTR(id.as_ptr()), role).ok()?;
        }
        Ok(())
    }
}

/// Domyślne wyjście. Trzymane między odczytami, bo otwieranie jest dużo droższe od czytania.
struct Output {
    id: String,
    vol: IAudioEndpointVolume,
    mixer: IAudioSessionManager2,
}

#[derive(Clone)]
struct App {
    key: String,
    name: String,
    icon: String,
}

#[derive(Default)]
struct Audio {
    devices: Option<IMMDeviceEnumerator>,
    output: Option<Output>,
    mic: Option<(String, IAudioEndpointVolume)>,
    /// Nazwy urządzeń po id.
    names: HashMap<String, String>,
    /// Programy po pid; None = proces już nie istnieje.
    apps: HashMap<u32, Option<App>>,
    /// Suwaki sesji z ostatniego odczytu, po kluczu programu.
    controls: Vec<(String, ISimpleAudioVolume)>,
}

impl Audio {
    fn run(&mut self, c: &Cmd) -> Result<()> {
        let none = std::ptr::null();
        unsafe {
            match c {
                Cmd::Volume(v) => match &self.output {
                    Some(o) => o.vol.SetMasterVolumeLevelScalar(unit(*v), none),
                    None => Ok(()),
                },
                Cmd::Mute(m) => match &self.output {
                    Some(o) => o.vol.SetMute(*m, none),
                    None => Ok(()),
                },
                Cmd::MicMute(m) => match &self.mic {
                    Some((_, v)) => v.SetMute(*m, none),
                    None => Ok(()),
                },
                Cmd::Output(id) | Cmd::Input(id) => {
                    let r = set_default(id);
                    // Kolejne polecenia z tej samej paczki mają trafić już w nowe urządzenie.
                    self.read();
                    r
                }
                Cmd::AppVolume(k, v) => self.each(k, |s| s.SetMasterVolume(unit(*v), none)),
                Cmd::AppMute(k, m) => self.each(k, |s| s.SetMute(*m, none)),
            }
        }
    }

    /// Ustawia wszystkie sesje programu, nawet gdy któraś właśnie zniknęła.
    fn each(&self, key: &str, f: impl Fn(&ISimpleAudioVolume) -> Result<()>) -> Result<()> {
        self.controls.iter().filter(|(k, _)| k == key).fold(Ok(()), |r, (_, s)| r.and(f(s)))
    }

    fn read(&mut self) -> Snapshot {
        self.snapshot().unwrap_or_else(|_| {
            // Usługa audio mogła wstać od nowa: stare obiekty są wtedy martwe.
            self.devices = None;
            self.output = None;
            self.mic = None;
            self.controls.clear();
            self.snapshot().unwrap_or_default()
        })
    }

    fn snapshot(&mut self) -> Result<Snapshot> {
        let en = match &self.devices {
            Some(e) => e.clone(),
            None => {
                let e: IMMDeviceEnumerator = unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)? };
                self.devices.insert(e).clone()
            }
        };
        let (out, mic) = (default_of(&en, eRender), default_of(&en, eCapture));
        let mut s = Snapshot {
            outputs: self.list(&en, eRender, out.as_ref())?,
            inputs: self.list(&en, eCapture, mic.as_ref())?,
            ..Default::default()
        };
        self.read_output(out, &mut s);
        s.mic = self.read_mic(mic);
        Ok(s)
    }

    fn list(&mut self, en: &IMMDeviceEnumerator, flow: EDataFlow, default: Option<&(IMMDevice, String)>) -> Result<Vec<Device>> {
        let mut out = vec![];
        unsafe {
            let all = en.EnumAudioEndpoints(flow, DEVICE_STATE_ACTIVE)?;
            for i in 0..all.GetCount()? {
                // Urządzenie może zniknąć w trakcie wyliczania.
                let Ok(d) = all.Item(i) else { continue };
                let Ok(id) = d.GetId().map(|p| take(p)) else { continue };
                let name = match self.names.get(&id) {
                    Some(n) => n.clone(),
                    None => {
                        let Some(n) = device_name(&d) else { continue };
                        self.names.insert(id.clone(), n.clone());
                        n
                    }
                };
                out.push(Device { default: default.is_some_and(|x| x.1 == id), id, name });
            }
        }
        out.sort_by_cached_key(|d| (d.name.to_lowercase(), d.id.clone()));
        Ok(out)
    }

    fn read_output(&mut self, device: Option<(IMMDevice, String)>, s: &mut Snapshot) {
        self.controls.clear();
        let Some((d, id)) = device else {
            self.output = None;
            return;
        };
        // Druga próba: urządzenie odłączone i podłączone ma to samo id, ale stare obiekty nie działają.
        for _ in 0..2 {
            let o = match self.output.take() {
                Some(o) if o.id == id => o,
                _ => match open(&d, &id) {
                    Ok(o) => o,
                    Err(_) => return,
                },
            };
            let r = unsafe { o.vol.GetMasterVolumeLevelScalar().and_then(|v| Ok((v, o.vol.GetMute()?))) };
            if let (Ok((vol, mute)), Ok(sessions)) = (r, self.mixer(&o.mixer)) {
                (s.vol, s.mute, s.sessions) = (vol, mute.as_bool(), sessions);
                self.output = Some(o);
                return;
            }
        }
    }

    fn read_mic(&mut self, device: Option<(IMMDevice, String)>) -> Option<bool> {
        let old = self.mic.take();
        let (d, id) = device?;
        let muted = |v: &IAudioEndpointVolume| unsafe { v.GetMute() }.ok().map(|m| m.as_bool());
        if let Some((_, v)) = old.filter(|(i, _)| *i == id) {
            if let Some(m) = muted(&v) {
                self.mic = Some((id, v));
                return Some(m);
            }
        }
        let v: IAudioEndpointVolume = unsafe { d.Activate(CLSCTX_ALL, None) }.ok()?;
        let m = muted(&v)?;
        self.mic = Some((id, v));
        Some(m)
    }

    fn mixer(&mut self, m: &IAudioSessionManager2) -> Result<Vec<Session>> {
        self.controls.clear();
        let mut rows: Vec<(bool, Session)> = vec![];
        let mut pids = vec![];
        unsafe {
            let all = m.GetSessionEnumerator()?;
            for i in 0..all.GetCount()? {
                let Ok(c) = all.GetSession(i).and_then(|c| c.cast::<IAudioSessionControl2>()) else { continue };
                let Ok(state) = c.GetState() else { continue };
                if state == AudioSessionStateExpired {
                    continue;
                }
                let Ok(v) = c.cast::<ISimpleAudioVolume>() else { continue };
                let (Ok(vol), Ok(mute)) = (v.GetMasterVolume(), v.GetMute()) else { continue };
                // S_FALSE też jest „sukcesem”, więc porównanie musi być dokładne.
                let app = if c.IsSystemSoundsSession() == S_OK {
                    App { key: SYSTEM.into(), name: "Dźwięki systemowe".into(), icon: String::new() }
                } else {
                    let pid = c.GetProcessId().unwrap_or(0);
                    pids.push(pid);
                    let Some(a) = self.apps.entry(pid).or_insert_with(|| identify(pid, &c)) else { continue };
                    a.clone()
                };
                self.controls.push((app.key.clone(), v));
                let (active, mute) = (state == AudioSessionStateActive, mute.as_bool());
                let Some((was, r)) = rows.iter_mut().find(|(_, r)| r.key == app.key) else {
                    rows.push((active, Session { key: app.key, name: app.name, icon: app.icon, vol, mute }));
                    continue;
                };
                // Wiersz pokazuje to, co słychać: grająca sesja jest ważniejsza od uśpionej.
                if active == *was {
                    r.vol = r.vol.max(vol);
                    r.mute &= mute;
                } else if active {
                    (*was, r.vol, r.mute) = (true, vol, mute);
                }
            }
        }
        // Windows używa numerów pid ponownie, więc nie pamiętamy zamkniętych programów.
        self.apps.retain(|p, _| pids.contains(p));
        rows.sort_by_cached_key(|(active, r)| (!active, r.key == SYSTEM, r.name.to_lowercase(), r.key.clone()));
        Ok(rows.into_iter().map(|(_, r)| r).collect())
    }
}

/// max/min zamiast clamp, bo NaN ma dać 0, a nie trafić do sterownika.
fn unit(v: f32) -> f32 {
    v.max(0.0).min(1.0)
}

/// Kopiuje napis przydzielony przez COM i zwalnia oryginał.
unsafe fn take(p: PWSTR) -> String {
    if p.is_null() {
        return String::new();
    }
    let s = String::from_utf16_lossy(p.as_wide());
    CoTaskMemFree(Some(p.0 as _));
    s
}

fn default_of(en: &IMMDeviceEnumerator, flow: EDataFlow) -> Option<(IMMDevice, String)> {
    unsafe {
        let d = en.GetDefaultAudioEndpoint(flow, eMultimedia).ok()?;
        let id = take(d.GetId().ok()?);
        Some((d, id))
    }
}

fn open(d: &IMMDevice, id: &str) -> Result<Output> {
    unsafe { Ok(Output { id: id.into(), vol: d.Activate(CLSCTX_ALL, None)?, mixer: d.Activate(CLSCTX_ALL, None)? }) }
}

fn device_name(d: &IMMDevice) -> Option<String> {
    // PKEY_Device_FriendlyName; wpisany ręcznie, żeby nie dokładać kolejnej części crate'a windows.
    let key = PROPERTYKEY { fmtid: GUID::from_u128(0xa45c254e_df1c_4efd_8020_67d146a850e0), pid: 14 };
    let v = unsafe { d.OpenPropertyStore(STGM_READ).ok()?.GetValue(&key).ok()? };
    Some(v.to_string()).filter(|s| !s.is_empty())
}

fn identify(pid: u32, c: &IAudioSessionControl2) -> Option<App> {
    unsafe {
        let mut path = String::new();
        match OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) {
            Ok(p) => {
                let mut b = [0u16; 1024];
                let mut n = b.len() as u32;
                if QueryFullProcessImageNameW(p, PROCESS_NAME_WIN32, PWSTR(b.as_mut_ptr()), &mut n).is_ok() {
                    path = String::from_utf16_lossy(&b[..n as usize]);
                }
                let _ = CloseHandle(p);
            }
            // Nie ma takiego procesu: sesja jeszcze wisi, ale nie ma czym sterować.
            Err(e) if e.code() == ERROR_INVALID_PARAMETER.to_hresult() => return None,
            Err(_) => {}
        }
        if path.is_empty() {
            // Proces chroniony: zostaje nazwa, którą sam podał (o ile nie jest odnośnikiem do zasobu).
            let name = c.GetDisplayName().map(|p| take(p)).unwrap_or_default();
            let name = if name.is_empty() || name.starts_with('@') { format!("Proces {pid}") } else { name };
            return Some(App { key: format!("pid:{pid}"), name, icon: String::new() });
        }
        Some(App { key: path.to_lowercase(), name: exe_name(&path), icon: path })
    }
}

/// Opis z pliku exe, a gdy go nie ma, sama nazwa pliku.
fn exe_name(path: &str) -> String {
    let desc = PROPERTYKEY { fmtid: GUID::from_u128(0x0cef7d53_fa64_11d1_a203_0000f81fedee), pid: 3 };
    let name = unsafe {
        SHCreateItemFromParsingName::<_, _, IShellItem2>(&HSTRING::from(path), None)
            .and_then(|i| i.GetString(&desc))
            .map(|p| take(p))
            .unwrap_or_default()
    };
    if !name.trim().is_empty() {
        return name.trim().into();
    }
    std::path::Path::new(path).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
}
