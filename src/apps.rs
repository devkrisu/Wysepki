//! Otwarte okna i przypięte aplikacje.

use std::collections::HashMap;
use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Storage::FileSystem::WIN32_FIND_DATAW;
use windows::Win32::System::Com::*;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled;
use windows::Win32::UI::Shell::PropertiesSystem::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

#[derive(Clone, Default)]
pub struct Info {
    pub key: String,
    pub icon: String,
    pub name: String,
}

#[derive(Clone)]
pub struct Win {
    pub h: isize,
    pub title: String,
    pub info: Info,
}

#[derive(Clone, Default, PartialEq)]
pub struct App {
    pub key: String,
    pub icon: String,
    pub name: String,
    pub launch: String,
    pub pinned: bool,
    /// Od ostatnio używanego.
    pub wins: Vec<isize>,
    /// Te same okna w stałej kolejności, żeby karty podglądu nie skakały.
    pub cards: Vec<isize>,
}

#[derive(Default)]
pub struct Tracker {
    cache: HashMap<isize, Info>,
    /// Okna w kolejności pojawiania się.
    seen: Vec<isize>,
    pinned: Vec<App>,
    pinned_at: Option<std::time::SystemTime>,
    order: Vec<String>,
}

pub fn hw(h: isize) -> HWND {
    HWND(h as *mut _)
}

fn from_buf(b: &[u16]) -> String {
    String::from_utf16_lossy(&b[..b.iter().position(|c| *c == 0).unwrap_or(b.len())])
}

pub fn title(h: HWND) -> String {
    let mut b = [0u16; 256];
    let n = unsafe { GetWindowTextW(h, &mut b) } as usize;
    String::from_utf16_lossy(&b[..n])
}

pub fn class(h: HWND) -> String {
    let mut b = [0u16; 128];
    let n = unsafe { GetClassNameW(h, &mut b) } as usize;
    String::from_utf16_lossy(&b[..n])
}

unsafe extern "system" fn collect(h: HWND, lp: LPARAM) -> BOOL {
    (*(lp.0 as *mut Vec<isize>)).push(h.0 as isize);
    TRUE
}

pub fn is_app_window(h: HWND) -> bool {
    unsafe {
        if !IsWindowVisible(h).as_bool() || GetWindowTextLengthW(h) == 0 {
            return false;
        }
        let ex = GetWindowLongW(h, GWL_EXSTYLE) as u32;
        let app = ex & WS_EX_APPWINDOW.0 != 0;
        if !app {
            let owned = GetWindow(h, GW_OWNER).map(|o| !o.is_invalid()).unwrap_or(false);
            if owned || ex & (WS_EX_TOOLWINDOW.0 | WS_EX_NOACTIVATE.0) != 0 {
                return false;
            }
        }
        let mut cloaked = 0u32;
        let _ = DwmGetWindowAttribute(h, DWMWA_CLOAKED, &mut cloaked as *mut _ as _, 4);
        cloaked == 0 && class(h) != "Progman"
    }
}

fn shell_string(path: &str, key: PROPERTYKEY) -> Option<String> {
    unsafe {
        let i: IShellItem2 = SHCreateItemFromParsingName(&HSTRING::from(path), None).ok()?;
        let p = i.GetString(&key).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as _));
        s.filter(|s| !s.is_empty())
    }
}

/// Dokąd prowadzi aplikacja z `shell:AppsFolder` (ścieżka do exe), jeśli to zwykły program.
pub fn link_target(path: &str) -> Option<String> {
    shell_string(path, PROPERTYKEY { fmtid: GUID::from_u128(0xb9b4b3fc_2b51_4a42_b5d8_324146afcf25), pid: 2 })
}

fn display_name(path: &str) -> Option<String> {
    unsafe {
        let i: IShellItem = SHCreateItemFromParsingName(&HSTRING::from(path), None).ok()?;
        let p = i.GetDisplayName(SIGDN_NORMALDISPLAY).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as _));
        s
    }
}

fn stem(path: &str) -> String {
    std::path::Path::new(path).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
}

pub fn exe_name(path: &str) -> String {
    let desc = PROPERTYKEY { fmtid: GUID::from_u128(0x0cef7d53_fa64_11d1_a203_0000f81fedee), pid: 3 };
    shell_string(path, desc).unwrap_or_else(|| stem(path))
}

fn window_aumid(h: HWND) -> Option<String> {
    unsafe {
        let ps: IPropertyStore = SHGetPropertyStoreForWindow(h).ok()?;
        let key = PROPERTYKEY { fmtid: GUID::from_u128(0x9f4c2855_9f79_4b39_a8d0_e1d42de1d5f3), pid: 5 };
        let v = ps.GetValue(&key).ok()?;
        Some(v.to_string()).filter(|s| !s.is_empty())
    }
}

fn identify(h: HWND) -> Info {
    unsafe {
        let mut pid = 0;
        GetWindowThreadProcessId(h, Some(&mut pid));
        let mut path = String::new();
        if let Ok(p) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) {
            let mut b = [0u16; 520];
            let mut n = b.len() as u32;
            if QueryFullProcessImageNameW(p, PROCESS_NAME_WIN32, PWSTR(b.as_mut_ptr()), &mut n).is_ok() {
                path = String::from_utf16_lossy(&b[..n as usize]);
            }
            let _ = CloseHandle(p);
        }
        if path.to_lowercase().ends_with("applicationframehost.exe") {
            if let Some(id) = window_aumid(h) {
                let item = format!("shell:AppsFolder\\{id}");
                let name = display_name(&item).unwrap_or_else(|| title(h));
                return Info { key: id.to_lowercase(), icon: item, name };
            }
        }
        Info { key: path.to_lowercase(), name: exe_name(&path), icon: path }
    }
}

fn pinned_dir() -> String {
    std::env::var("APPDATA").unwrap_or_default() + "\\Microsoft\\Internet Explorer\\Quick Launch\\User Pinned\\TaskBar"
}

fn read_pinned() -> Vec<App> {
    let mut out = vec![];
    for e in std::fs::read_dir(pinned_dir()).into_iter().flatten().flatten() {
        let p = e.path();
        if !p.extension().is_some_and(|x| x.eq_ignore_ascii_case("lnk")) {
            continue;
        }
        let path = p.to_string_lossy().into_owned();
        let mut target = (|| unsafe {
            let l: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).ok()?;
            l.cast::<IPersistFile>().ok()?.Load(&HSTRING::from(path.as_str()), STGM_READ).ok()?;
            let mut b = [0u16; 520];
            l.GetPath(&mut b, std::ptr::null_mut::<WIN32_FIND_DATAW>(), 0).ok()?;
            Some(from_buf(&b))
        })()
        .unwrap_or_default();
        let name = stem(&path);
        // Skrót Eksploratora nie ma ścieżki docelowej, tylko identyfikator powłoki.
        if target.is_empty() && name.to_lowercase().contains("explorer") {
            target = std::env::var("WINDIR").unwrap_or_default() + "\\explorer.exe";
        }
        out.push(App { key: target.to_lowercase(), icon: path.clone(), name, launch: path, pinned: true, ..Default::default() });
    }
    out
}

impl Tracker {
    /// Okna od wierzchu do spodu.
    pub fn windows(&mut self) -> Vec<Win> {
        let mut all: Vec<isize> = vec![];
        unsafe {
            let _ = EnumWindows(Some(collect), LPARAM(&mut all as *mut _ as isize));
        }
        all.retain(|h| is_app_window(hw(*h)));
        self.cache.retain(|h, _| all.contains(h));
        self.seen.retain(|h| all.contains(h));
        for h in &all {
            if !self.seen.contains(h) {
                self.seen.push(*h);
            }
        }
        all.into_iter()
            .map(|h| Win {
                h,
                title: title(hw(h)),
                info: self.cache.entry(h).or_insert_with(|| identify(hw(h))).clone(),
            })
            .collect()
    }

    /// Ikony na pasek: przypięte, potem otwarte w stałej kolejności.
    pub fn apps(&mut self, wins: &[Win]) -> Vec<App> {
        let at = std::fs::metadata(pinned_dir()).and_then(|m| m.modified()).ok();
        if at != self.pinned_at {
            self.pinned_at = at;
            self.pinned = read_pinned();
        }
        let mut out = self.pinned.clone();
        self.order.retain(|k| wins.iter().any(|w| w.info.key == *k));
        for w in wins.iter().rev() {
            if !self.order.contains(&w.info.key) {
                self.order.push(w.info.key.clone());
            }
        }
        for k in &self.order {
            let mine: Vec<&Win> = wins.iter().filter(|w| w.info.key == *k).collect();
            let hs: Vec<isize> = mine.iter().map(|w| w.h).collect();
            let cards = self.seen.iter().copied().filter(|h| hs.contains(h)).collect();
            if let Some(p) = out.iter_mut().find(|p| p.key == *k) {
                p.wins = hs;
                p.cards = cards;
            } else {
                let i = &mine[0].info;
                out.push(App {
                    key: k.clone(),
                    icon: i.icon.clone(),
                    name: i.name.clone(),
                    launch: i.icon.clone(),
                    pinned: false,
                    wins: hs,
                    cards,
                });
            }
        }
        out
    }
}

/// Aktywne okno programu; okno dialogowe liczy się jako jego okno główne.
/// Idziemy w górę tylko do okna z listy, bo niektóre programy mają jeszcze niewidoczne okno nad głównym.
pub fn foreground(wins: &[Win]) -> isize {
    unsafe {
        let first = GetForegroundWindow();
        let mut h = first;
        for _ in 0..8 {
            if wins.iter().any(|w| w.h == h.0 as isize) {
                return h.0 as isize;
            }
            match GetWindow(h, GW_OWNER) {
                Ok(o) if !o.is_invalid() => h = o,
                _ => break,
            }
        }
        first.0 as isize
    }
}

/// Przenosi okno na wierzch.
pub fn activate(h: HWND) {
    unsafe {
        // Gdy program ma otwarte okno dialogowe, klawiatura musi trafić do niego, a nie do zablokowanego rodzica.
        let top = GetLastActivePopup(h);
        let usable = !top.is_invalid() && IsWindowVisible(top).as_bool() && IsWindowEnabled(top).as_bool();
        let target = if usable { top } else { h };
        // Okna działającego jako administrator nie wolno nam przywrócić wprost; poniższe wywołanie potrafi.
        let refused = IsIconic(h).as_bool() && !ShowWindowAsync(h, SW_RESTORE).as_bool();
        // Zdarzenie wejścia z naszego procesu daje prawo do zmiany aktywnego okna.
        crate::hooks::dummy();
        if !SetForegroundWindow(target).as_bool() || refused {
            SwitchToThisWindow(h, true);
        }
    }
}

/// Uruchamia w osobnym wątku, bo powłoka potrafi chwilę myśleć.
pub fn run(file: &str, verb: &'static str, args: &str) {
    let (file, args) = (file.to_string(), args.to_string());
    std::thread::spawn(move || {
        crate::com_init(true);
        unsafe {
            let _ = AllowSetForegroundWindow(ASFW_ANY);
            let v = HSTRING::from(verb);
            ShellExecuteW(None, &v, &HSTRING::from(file), &HSTRING::from(args), None, SW_SHOWNORMAL);
        }
    });
}
