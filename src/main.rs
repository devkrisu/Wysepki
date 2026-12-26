//! Wysepki – lekka nakładka na Windows 11: pasek z wysepkami, wyszukiwarka i Alt+Tab.
//!
//!   wysepki.exe            uruchamia nakładkę
//!   wysepki.exe --stop     zamyka ją i przywraca pasek zadań
//!   wysepki.exe --restore  awaryjnie pokazuje zwykły pasek zadań
//!   wysepki.exe --keep     uruchamia bez chowania zwykłego paska (do prób)

#![windows_subsystem = "windows"]

mod ai;
mod apps;
mod bar;
mod calendar;
mod gfx;
mod hooks;
mod images;
mod media;
mod net;
mod preview;
mod quick;
mod search;
mod sound;
mod switcher;
mod sys;
mod taskbar;
mod taskman;
mod tray;

use bar::{Bar, Hit};
use gfx::{Gfx, Img, Surface};
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::atomic::{AtomicIsize, Ordering::Relaxed};
use std::time::Instant;
use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::DataExchange::*;
use windows::Win32::System::LibraryLoader::*;
use windows::Win32::System::Memory::*;
use windows::Win32::System::SystemInformation::GetTickCount64;
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::Accessibility::*;
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

pub const M_SEARCH: u32 = WM_APP + 1;
pub const M_SW_KEY: u32 = WM_APP + 2;
pub const M_SW_COMMIT: u32 = WM_APP + 3;
pub const M_MEDIA: u32 = WM_APP + 4;
pub const M_ICON: u32 = WM_APP + 5;
pub const M_INDEX: u32 = WM_APP + 6;
pub const M_AI: u32 = WM_APP + 7;
pub const M_FG: u32 = WM_APP + 8;
pub const M_DEACT: u32 = WM_APP + 9;
pub const M_RELAYOUT: u32 = WM_APP + 10;
pub const M_SW_CANCEL: u32 = WM_APP + 11;
pub const M_SOUND: u32 = WM_APP + 12;
pub const M_NET: u32 = WM_APP + 13;
pub const M_PANEL_OFF: u32 = WM_APP + 14;
pub const M_TRAY: u32 = WM_APP + 15;

pub const K_CTL: isize = 1;
pub const K_BAR: isize = 2;
pub const K_SEARCH: isize = 3;
pub const K_SWITCH: isize = 4;
pub const K_PANEL: isize = 5;

const T_TICK: usize = 1;
const T_ANIM: usize = 2;
const T_EQ: usize = 3;
const T_HOVER: usize = 4;
const T_LOOSE: usize = 5;

static CTL: AtomicIsize = AtomicIsize::new(0);

/// Bezpieczne z każdego wątku: zostawia wiadomość dla wątku okien.
pub fn post(msg: u32, w: usize, l: isize) {
    let h = CTL.load(Relaxed);
    if h != 0 {
        unsafe {
            let _ = PostMessageW(HWND(h as _), msg, WPARAM(w), LPARAM(l));
        }
    }
}

pub fn com_init(sta: bool) {
    unsafe {
        let _ = CoInitializeEx(None, if sta { COINIT_APARTMENTTHREADED } else { COINIT_MULTITHREADED });
    }
}

pub fn clipboard_get() -> Option<String> {
    unsafe {
        OpenClipboard(None).ok()?;
        let s = GetClipboardData(13).ok().and_then(|h| {
            let g = HGLOBAL(h.0);
            let p = GlobalLock(g) as *const u16;
            if p.is_null() {
                return None;
            }
            let s = PCWSTR(p).to_string().ok();
            let _ = GlobalUnlock(g);
            s
        });
        let _ = CloseClipboard();
        s
    }
}

fn clipboard_set(s: &str) {
    unsafe {
        let w: Vec<u16> = s.encode_utf16().chain([0]).collect();
        if OpenClipboard(HWND(CTL.load(Relaxed) as _)).is_err() {
            return;
        }
        let _ = EmptyClipboard();
        if let Ok(g) = GlobalAlloc(GMEM_MOVEABLE, w.len() * 2) {
            let p = GlobalLock(g) as *mut u16;
            if !p.is_null() {
                std::ptr::copy_nonoverlapping(w.as_ptr(), p, w.len());
                let _ = GlobalUnlock(g);
                let _ = SetClipboardData(13, HANDLE(g.0));
            }
        }
        let _ = CloseClipboard();
    }
}

fn make_window(kind: isize, focus: bool) -> Result<HWND> {
    unsafe {
        let mut ex = WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW;
        if !focus {
            ex |= WS_EX_NOACTIVATE;
        }
        let inst = GetModuleHandleW(None)?;
        let h = CreateWindowExW(ex, w!("Wysepki"), w!("Wysepki"), WS_POPUP, 0, 0, 1, 1, None, None, inst, None)?;
        SetWindowLongPtrW(h, GWLP_USERDATA, kind);
        Ok(h)
    }
}

/// Okienko nad paskiem. Istnieje tylko, gdy jest otwarte, więc zamknięte nie zajmuje pamięci.
pub struct Popup {
    pub hwnd: HWND,
    pub surf: Surface,
    pub scale: f32,
    pub w: f32,
    pub h: f32,
    pub mouse: Option<(f32, f32)>,
    org: (f32, f32),
    mon: (f32, f32),
    pos: (i32, i32),
    born: Instant,
    shown: bool,
}

impl Drop for Popup {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

impl Popup {
    pub fn new(g: &Gfx, b: &Bar, kind: isize, x: f32, w: f32, h: f32, focus: bool) -> Result<Popup> {
        let mon = b.size();
        let x = x.clamp(8.0, (mon.0 - w - 8.0).max(8.0));
        let y = mon.1 - 48.0 - h - 6.0;
        let k = b.scale;
        let mut surf = Surface::new(g, (w * k) as i32, (h * k) as i32, k)?;
        if let Some(i) = &b.wall {
            surf.set_wall(i);
        }
        Ok(Popup {
            hwnd: make_window(kind, focus)?,
            surf,
            scale: k,
            w,
            h,
            mouse: None,
            org: (x, y),
            mon,
            pos: (b.mon.left + (x * k) as i32, b.mon.top + (y * k) as i32),
            born: Instant::now(),
            shown: false,
        })
    }

    pub fn begin(&self) {
        self.surf.begin();
        self.surf.glass(gfx::r(0.0, 0.0, self.w, self.h), 20.0, self.org, self.mon, 0.76);
    }

    pub fn end(&self) {
        self.surf.end();
    }

    /// Prostokąt z okna w pikselach ekranu.
    pub fn on_screen(&self, a: gfx::R) -> RECT {
        let k = self.scale;
        RECT {
            left: self.pos.0 + (a.x * k) as i32,
            top: self.pos.1 + (a.y * k) as i32,
            right: self.pos.0 + (a.right() * k) as i32,
            bottom: self.pos.1 + (a.bottom() * k) as i32,
        }
    }

    /// Ile miejsca jest nad paskiem na tym monitorze.
    pub fn room(&self) -> f32 {
        self.mon.1 - 48.0 - 6.0 - 8.0
    }

    /// Zmienia rozmiar; dolna krawędź zostaje na miejscu.
    pub fn resize(&mut self, g: &Gfx, w: f32, h: f32, wall: Option<&Img>) -> Result<()> {
        let k = self.scale;
        let mut surf = Surface::new(g, (w * k) as i32, (h * k) as i32, k)?;
        if let Some(i) = wall {
            surf.set_wall(i);
        }
        self.pos.1 += self.surf.h - surf.h;
        self.org.1 += self.h - h;
        (self.w, self.h, self.surf) = (w, h, surf);
        Ok(())
    }

    /// Pokazuje z krótkim wjazdem od dołu. Zwraca true, dopóki animacja trwa.
    pub fn show(&mut self) -> bool {
        let t = (self.born.elapsed().as_secs_f32() / 0.16).min(1.0);
        let e = 1.0 - (1.0 - t).powi(3);
        let dy = ((1.0 - e) * 16.0 * self.scale) as i32;
        self.surf.present(self.hwnd, self.pos.0, self.pos.1 + dy, e);
        if !self.shown {
            self.shown = true;
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
            }
        }
        t < 1.0
    }

    pub fn show_now(&mut self) {
        self.born = Instant::now() - std::time::Duration::from_secs(1);
        self.show();
    }
}

/// Co pokazuje okienko nad paskiem. Naraz otwarte jest najwyżej jedno.
enum View {
    Ai,
    Cal(calendar::Cal),
    Quick(quick::Quick),
    Preview(preview::Preview),
    Tray(tray::View),
}

struct Panel {
    view: View,
    popup: Popup,
    bar: usize,
}

pub struct App {
    pub g: Gfx,
    pub sys: sys::Sys,
    pub icons: images::Icons,
    pub apps: Vec<apps::App>,
    pub fg: isize,
    pub frame: u32,
    bars: Vec<Bar>,
    tracker: apps::Tracker,
    media: std::sync::mpsc::Sender<media::Cmd>,
    search: Option<search::Search>,
    switcher: Option<switcher::Switcher>,
    panel: Option<Panel>,
    /// Ile kroków kursor jest już poza panelem, który zamyka się sam.
    idle: u32,
    /// Ikona pod kursorem (pasek, aplikacja) i ile kroków już na niej stoi.
    hover: Option<(usize, String, u32)>,
    /// Aplikacja właśnie kliknięta: podgląd wróci dopiero, gdy kursor z niej zjedzie.
    muted: Option<String>,
    /// Czy chodzi zegar podglądu (T_HOVER).
    hovering: bool,
    /// Otwarte jest menu pod prawym przyciskiem.
    menu: bool,
    /// Urządzenie, z którego pasek czyta głośność.
    output: String,
    /// Okna od ostatnio używanego.
    mru: Vec<isize>,
    uses: HashMap<String, u32>,
    keep: bool,
    /// Ile jeszcze sekund pokazywać zwykły pasek (dla ikon zasobnika).
    peek: u32,
    anim: bool,
    eq: bool,
    ticks: u32,
    closed_at: u64,
}

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
}

fn with<T>(f: impl FnOnce(&mut App) -> T) -> Option<T> {
    APP.with(|a| a.try_borrow_mut().ok().and_then(|mut a| a.as_mut().map(f)))
}

fn data_file() -> Option<std::path::PathBuf> {
    Some(std::env::current_exe().ok()?.with_file_name("uzycie.txt"))
}

fn load_uses() -> HashMap<String, u32> {
    let text = data_file().and_then(|p| std::fs::read_to_string(p).ok()).unwrap_or_default();
    text.lines().filter_map(|l| l.split_once('\t')).filter_map(|(n, id)| Some((id.to_string(), n.parse().ok()?))).collect()
}

unsafe extern "system" fn add_monitor(h: HMONITOR, _: HDC, _: *mut RECT, lp: LPARAM) -> BOOL {
    (*(lp.0 as *mut Vec<HMONITOR>)).push(h);
    TRUE
}

impl App {
    fn new(keep: bool) -> Result<App> {
        let mut a = App {
            g: Gfx::new()?,
            sys: Default::default(),
            icons: images::Icons::new(),
            apps: vec![],
            fg: 0,
            frame: 0,
            bars: vec![],
            tracker: Default::default(),
            media: media::start(),
            search: None,
            switcher: None,
            panel: None,
            idle: 0,
            hover: None,
            muted: None,
            hovering: false,
            menu: false,
            output: String::new(),
            mru: vec![],
            uses: load_uses(),
            keep,
            peek: 0,
            anim: false,
            eq: false,
            ticks: 0,
            closed_at: 0,
        };
        a.sys.tick();
        a.build_bars();
        a.refresh();
        Ok(a)
    }

    fn build_bars(&mut self) {
        for b in self.bars.drain(..) {
            unsafe {
                let _ = DestroyWindow(b.hwnd);
            }
        }
        let mut mons: Vec<HMONITOR> = vec![];
        unsafe {
            let _ = EnumDisplayMonitors(None, None, Some(add_monitor), LPARAM(&mut mons as *mut _ as isize));
            for m in mons {
                let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
                if !GetMonitorInfoW(m, &mut mi).as_bool() {
                    continue;
                }
                let (mut dx, mut dy) = (96, 96);
                let _ = GetDpiForMonitor(m, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
                let Ok(h) = make_window(K_BAR, false) else { continue };
                match Bar::new(&self.g, h, mi.rcMonitor, dx as f32 / 96.0) {
                    Ok(b) => {
                        self.bars.push(b);
                        let _ = ShowWindow(h, SW_SHOWNOACTIVATE);
                    }
                    Err(_) => {
                        let _ = DestroyWindow(h);
                    }
                }
            }
        }
        self.redraw();
    }

    pub fn ai_label(&self) -> String {
        match &*ai::DATA.lock().unwrap() {
            Some(d) => match d.codex.first() {
                Some(l) if d.d7 == 0 => format!("{:.0}%", l.pct),
                _ if d.d7 > 0 => ai::short(d.h5),
                _ => String::new(),
            },
            None => String::new(),
        }
    }

    fn redraw(&mut self) {
        let mut bars = std::mem::take(&mut self.bars);
        let mut moving = false;
        for b in &mut bars {
            moving |= b.draw(self);
        }
        self.bars = bars;
        if moving {
            self.animate();
        }
    }

    fn animate(&mut self) {
        if !self.anim {
            self.anim = true;
            unsafe { SetTimer(HWND(CTL.load(Relaxed) as _), T_ANIM, 15, None) };
        }
    }

    fn anim_step(&mut self) {
        let mut more = false;
        if let Some(s) = &mut self.search {
            more |= s.popup.show();
        }
        if let Some(p) = &mut self.panel {
            more |= p.popup.show();
        }
        let mut bars = std::mem::take(&mut self.bars);
        for b in &mut bars {
            more |= b.draw(self);
        }
        self.bars = bars;
        if !more {
            self.anim = false;
            unsafe {
                let _ = KillTimer(HWND(CTL.load(Relaxed) as _), T_ANIM);
            }
        }
    }

    /// Pasek na monitorze, na którym jest kursor. None tylko wtedy, gdy nie ma żadnego monitora.
    fn here(&self) -> Option<usize> {
        let p = cursor();
        let at = self
            .bars
            .iter()
            .position(|b| p.x >= b.mon.left && p.x < b.mon.right && p.y >= b.mon.top && p.y < b.mon.bottom)
            .unwrap_or(0);
        (at < self.bars.len()).then_some(at)
    }

    fn tick(&mut self) {
        hooks::ALIVE.store(unsafe { GetTickCount64() }, Relaxed);
        self.ticks += 1;
        self.sys.tick();
        if self.bars.is_empty() {
            // Przebudowa trafiła na chwilę bez monitorów (uśpienie, pulpit zdalny).
            self.build_bars();
        }
        if self.peek > 0 {
            let low = self.here().map(|i| &self.bars[i]).is_some_and(|b| cursor().y >= b.mon.bottom - (48.0 * b.scale) as i32);
            if low || taskbar::tray_flyout_open() {
                self.peek = 3;
            } else {
                self.peek -= 1;
            }
        }
        // Film czy gra może przejść na pełny ekran bez zmiany aktywnego okna.
        self.refresh();
        self.sync_eq();
        self.close_idle_ai();
        taskman::tidy();
        match &mut self.panel {
            Some(Panel { view: View::Cal(_), .. }) => self.draw_panel(),
            Some(Panel { view: View::Quick(q), .. }) => q.recheck(),
            _ => {}
        }
        // Ostatnia deska ratunku, gdyby hak przegapił puszczenie Alta. Jeśli je widział,
        // w kolejce czeka już zatwierdzenie i nie wolno go uprzedzić.
        if self.switcher.is_some() && !hooks::held(VK_MENU) && hooks::SWITCHING.swap(false, Relaxed) {
            self.switcher = None;
        }
        if !self.keep && self.peek == 0 {
            taskbar::hide();
        }
        // Tapeta (np. „W centrum uwagi") może się zmienić bez powiadomienia.
        if self.ticks % 300 == 0 {
            self.reload_wall();
        }
        self.redraw();
    }

    /// Panel AI znika sam, gdy kursor odjedzie od niego i od paska.
    fn close_idle_ai(&mut self) {
        let Some(Panel { view: View::Ai, popup, .. }) = &self.panel else { return };
        let (c, rc) = (cursor(), rect(popup.hwnd));
        let inside = c.x >= rc.left - 8 && c.x < rc.right + 8 && c.y >= rc.top - 8;
        self.idle = if inside { 0 } else { self.idle + 1 };
        if self.idle >= 2 {
            self.panel = None;
        }
    }

    fn reload_wall(&mut self) {
        for b in &mut self.bars {
            b.wall = images::wallpaper(b.mon);
        }
    }

    /// Odświeża listę okien, ikony na pasku i chowanie paska pod pełnym ekranem.
    fn refresh(&mut self) {
        let wins = self.tracker.windows();
        let h = unsafe { GetForegroundWindow() };
        self.fg = apps::foreground(&wins);
        self.mru.retain(|m| wins.iter().any(|w| w.h == *m));
        if wins.iter().any(|w| w.h == self.fg) {
            self.mru.retain(|m| *m != self.fg);
            self.mru.insert(0, self.fg);
        }
        let shell = matches!(apps::class(h).as_str(), "Progman" | "WorkerW" | "Wysepki" | "");
        let mut any = false;
        for b in &mut self.bars {
            let m = b.mon;
            let covers = |r: RECT| r.left <= m.left && r.top <= m.top && r.right >= m.right && r.bottom >= m.bottom;
            // Liczy się wierzchnie okno na tym monitorze, bo film ma zostać czysty także wtedy,
            // gdy klikasz coś na drugim. Pomijamy nakładki przepuszczające mysz i małe okna
            // „zawsze na wierzchu", które mogą wisieć nad filmem.
            let top = wins.iter().map(|w| apps::hw(w.h)).find(|w| {
                let r = rect(*w);
                let (x, y) = ((r.left + r.right) / 2, (r.top + r.bottom) / 2);
                let ex = unsafe { GetWindowLongW(*w, GWL_EXSTYLE) } as u32;
                x >= m.left && x < m.right && y >= m.top && y < m.bottom && ex & WS_EX_TRANSPARENT.0 == 0 && (ex & WS_EX_TOPMOST.0 == 0 || covers(r))
            });
            // Liczą się tylko prawdziwe okna. Menu niektórych programów rozciągają na cały ekran
            // niewidoczną warstwę, która łapie kliknięcia, i pasek znikał razem z ich otwarciem.
            let ex = unsafe { GetWindowLongW(h, GWL_EXSTYLE) } as u32;
            let veil = !wins.iter().any(|w| w.h == h.0 as isize)
                && ex & (WS_EX_TOOLWINDOW.0 | WS_EX_LAYERED.0 | WS_EX_NOACTIVATE.0 | WS_EX_TRANSPARENT.0) != 0;
            let active = !shell && !veil && covers(rect(h));
            any |= active;
            let hide = active || top.is_some_and(|w| covers(rect(w))) || self.peek > 0;
            if hide != b.hidden {
                b.hidden = hide;
                unsafe {
                    let _ = ShowWindow(b.hwnd, if hide { SW_HIDE } else { SW_SHOWNOACTIVATE });
                }
            }
        }
        hooks::FULLSCREEN.store(any, Relaxed);
        self.apps = self.tracker.apps(&wins);
        self.sync_preview();
    }
    fn sync_eq(&mut self) {
        let on = media::NOW.lock().unwrap().as_ref().is_some_and(|n| n.playing) && self.bars.iter().any(|b| !b.hidden);
        if on != self.eq {
            self.eq = on;
            unsafe {
                let c = HWND(CTL.load(Relaxed) as _);
                if on {
                    SetTimer(c, T_EQ, 66, None);
                } else {
                    let _ = KillTimer(c, T_EQ);
                }
            }
        }
    }

    // ---------- Wyszukiwarka ----------

    fn toggle_search(&mut self) {
        if self.search.is_some() {
            return self.close_search();
        }
        self.panel = None;
        // Klik w ikonę Start najpierw zabiera fokus (zamyka okno) – nie otwieraj go od razu ponownie.
        if unsafe { GetTickCount64() } - self.closed_at < 250 {
            return;
        }
        let Some(i) = self.here() else { return };
        if let Ok(mut s) = search::Search::new(&self.g, &self.bars[i], &self.uses) {
            s.draw(&self.g, &self.icons);
            apps::activate(s.popup.hwnd);
            self.search = Some(s);
            self.animate();
        }
    }

    fn close_search(&mut self) {
        if self.search.take().is_some() {
            self.closed_at = unsafe { GetTickCount64() };
            let used: Vec<String> = self.apps.iter().map(|a| a.icon.clone()).collect();
            self.icons.keep_only(&used);
        }
    }

    fn draw_search(&mut self, requery: bool) {
        if let Some(s) = &mut self.search {
            if requery {
                s.update(&self.uses);
            }
            s.draw(&self.g, &self.icons);
        }
    }

    fn perform(&mut self, d: search::Do) {
        use search::{Do, Kind};
        self.close_search();
        let (Do::Open(i) | Do::Admin(i) | Do::Location(i)) = &d;
        if matches!(i.kind, Kind::App | Kind::File | Kind::Folder) {
            *self.uses.entry(i.id.clone()).or_default() += 1;
            let text: String = self.uses.iter().map(|(k, n)| format!("{n}\t{k}\n")).collect();
            if let Some(p) = data_file() {
                let _ = std::fs::write(p, text);
            }
        }
        let name = search::shell_name(i);
        match (&d, i.kind) {
            (Do::Location(_), k) => {
                let path = if k == Kind::App { apps::link_target(&name) } else { Some(name) };
                if let Some(p) = path {
                    apps::run("explorer.exe", "open", &format!("/select,\"{p}\""));
                }
            }
            (Do::Admin(_), _) => apps::run(&name, "runas", ""),
            (_, Kind::App | Kind::File | Kind::Folder) => apps::run(&name, "open", ""),
            (_, Kind::Setting) => apps::run(&format!("ms-settings:{}", i.id), "open", ""),
            (_, Kind::Calc) => clipboard_set(&i.id),
            (_, Kind::Web) => {
                let q: String = i.id.bytes().map(|b| if b.is_ascii_alphanumeric() { (b as char).to_string() } else { format!("%{b:02X}") }).collect();
                apps::run(&format!("https://www.google.com/search?q={q}"), "open", "");
            }
            (_, Kind::Cmd) => match i.id.as_str() {
                "lock" => apps::run("rundll32.exe", "open", "user32.dll,LockWorkStation"),
                "tray" => self.show_tray(),
                "background" => {
                    if let Some(i) = self.here() {
                        self.toggle_tray(i);
                    }
                }
                _ => unsafe { PostQuitMessage(0) },
            },
        }
    }

    // ---------- Alt+Tab ----------

    fn switch_key(&mut self, vk: u16, back: bool) {
        if self.switcher.is_none() {
            if VIRTUAL_KEY(vk) != VK_TAB {
                return;
            }
            self.close_search();
            self.panel = None;
            let mut wins = self.tracker.windows();
            // Kolejność okien w systemie zaczyna się od „zawsze na wierzchu", więc układamy po użyciu;
            // zminimalizowane na koniec, jak w Windows.
            let last = self.mru.len();
            wins.sort_by_key(|w| {
                let small = unsafe { IsIconic(apps::hw(w.h)) }.as_bool();
                (small, self.mru.iter().position(|m| *m == w.h).unwrap_or(last))
            });
            let fg = apps::foreground(&wins);
            let Some(i) = self.here() else { return };
            let Ok(s) = switcher::Switcher::new(&self.g, &self.bars[i], wins, fg) else { return };
            self.switcher = Some(s);
        }
        let s = self.switcher.as_mut().unwrap();
        match s.key(vk, back) {
            switcher::Out::Close => self.switcher = None,
            switcher::Out::Stay => s.draw(&self.g, &self.icons),
        }
    }

    fn switch_commit(&mut self) {
        if let Some(h) = self.switcher.take().and_then(|s| s.selected()) {
            apps::activate(apps::hw(h));
        }
    }

    // ---------- Pasek ----------

    fn show_tray(&mut self) {
        self.peek = 5;
        self.panel = None;
        self.refresh();
        taskbar::show();
    }

    // ---------- Okienka nad paskiem ----------

    fn open_panel(&mut self, bar: usize, view: View, x: f32, w: f32, h: f32) {
        self.close_search();
        let focus = matches!(view, View::Cal(_) | View::Quick(_) | View::Tray(_));
        let Ok(popup) = Popup::new(&self.g, &self.bars[bar], K_PANEL, x - w / 2.0, w, h, focus) else { return };
        let hwnd = popup.hwnd;
        self.idle = 0;
        // Poprzednie okienko znika dopiero, gdy nowe jest już narysowane, więc nic nie miga.
        let old = self.panel.replace(Panel { view, popup, bar });
        self.draw_panel();
        drop(old);
        if focus {
            // Aktywne okno dostaje klawiaturę i zamyka się po kliknięciu gdziekolwiek obok.
            apps::activate(hwnd);
        }
        self.animate();
    }

    fn draw_panel(&mut self) {
        let Some(Panel { view, popup, bar }) = &mut self.panel else { return };
        match view {
            View::Ai => {
                let Some(d) = ai::DATA.lock().unwrap().clone() else { return };
                ai::draw(popup, &self.g, &d);
            }
            View::Cal(c) => c.draw(popup, &self.g),
            View::Quick(q) => {
                q.draw(popup, &self.g, &self.icons, self.bars.get(*bar).and_then(|b| b.wall.as_ref()));
            }
            View::Preview(p) => return p.draw(popup, &self.g, &self.icons, self.fg),
            View::Tray(t) => {
                let h = t.height(popup.room());
                if (h - popup.h).abs() > 0.5 {
                    let wall = self.bars.get(*bar).and_then(|b| b.wall.as_ref());
                    let _ = popup.resize(&self.g, popup.w, h, wall);
                }
                t.draw(popup, &self.g, &self.icons);
            }
        }
        popup.show();
    }

    fn toggle_ai(&mut self, bar: usize) {
        if matches!(&self.panel, Some(Panel { view: View::Ai, .. })) {
            self.panel = None;
            return;
        }
        let Some(h) = ai::DATA.lock().unwrap().as_ref().map(ai::height) else { return };
        let x = self.bars[bar].anchor(Hit::Ai);
        self.open_panel(bar, View::Ai, x, ai::W, h);
    }

    fn toggle_cal(&mut self, bar: usize) {
        if matches!(&self.panel, Some(Panel { view: View::Cal(_), .. })) {
            self.panel = None;
            return;
        }
        let x = self.bars[bar].anchor(Hit::Clock);
        self.open_panel(bar, View::Cal(calendar::Cal::new()), x, calendar::W, calendar::HT);
    }

    fn toggle_quick(&mut self, bar: usize) {
        if matches!(&self.panel, Some(Panel { view: View::Quick(_), .. })) {
            self.panel = None;
            return;
        }
        let x = self.bars[bar].anchor(Hit::Status);
        self.open_panel(bar, View::Quick(quick::Quick::new()), x, quick::W, quick::height());
    }

    fn toggle_tray(&mut self, bar: usize) {
        if matches!(&self.panel, Some(Panel { view: View::Tray(_), .. })) {
            self.panel = None;
            return;
        }
        let mut t = tray::View::new(self.mru.first().copied().unwrap_or(0));
        let x = self.bars[bar].anchor(Hit::Tray);
        let h = t.height(self.bars[bar].size().1 - 62.0);
        self.open_panel(bar, View::Tray(t), x, tray::W, h);
    }

    /// Pilnuje zasobnika, który został na ekranie obok menu programu.
    fn loose_step(&mut self) {
        let done = match &mut self.panel {
            Some(Panel { view: View::Tray(t), .. }) if !self.menu => t.done(),
            Some(Panel { view: View::Tray(_), .. }) => return,
            _ => None,
        };
        if done == Some(true) {
            self.panel = None;
        }
        if done != Some(false) {
            unsafe {
                let _ = KillTimer(HWND(CTL.load(Relaxed) as _), T_LOOSE);
            }
        }
    }

    // ---------- Podgląd okien ----------

    fn open_preview(&mut self, bar: usize, key: &str) {
        let Some(i) = self.apps.iter().position(|a| a.key == key && !a.cards.is_empty()) else { return };
        let b = &self.bars[bar];
        let (x, mw) = (b.anchor(Hit::App(i)), b.size().0);
        let w = preview::width(self.apps[i].cards.len(), mw);
        let Ok(popup) = Popup::new(&self.g, b, K_PANEL, x - w / 2.0, w, preview::HT, false) else { return };
        let view = View::Preview(preview::Preview::new(&self.apps[i], popup.hwnd, mw));
        self.idle = 0;
        let old = self.panel.replace(Panel { view, popup, bar });
        self.draw_panel();
        drop(old);
    }

    /// Okno zamknięte albo otwarte w trakcie podglądu: przebuduj karty.
    fn sync_preview(&mut self) {
        let Some(Panel { view: View::Preview(p), bar, .. }) = &self.panel else { return };
        let (bar, key) = (*bar, p.key.clone());
        let now = self.apps.iter().find(|a| a.key == key).map(|a| a.cards.as_slice()).unwrap_or_default();
        if now.is_empty() {
            self.panel = None;
        } else if !now.starts_with(&p.wins) || now.len() != p.wins.len() + p.more {
            self.open_preview(bar, &key);
        }
    }

    /// Co 80 ms, dopóki kursor jest na ikonach albo podgląd jest otwarty.
    fn hover_step(&mut self) {
        let over = self.bars.iter().enumerate().filter(|(_, b)| !b.hidden).find_map(|(i, b)| match b.hit() {
            Some(Hit::App(k)) => self.apps.get(k).filter(|a| !a.wins.is_empty()).map(|a| (i, a.key.clone())),
            _ => None,
        });
        if self.muted.is_some() && over.as_ref().map(|o| &o.1) != self.muted.as_ref() {
            self.muted = None;
        }
        let open = match &self.panel {
            Some(Panel { view: View::Preview(p), bar, .. }) => Some((*bar, p.key.clone())),
            _ => None,
        };
        let busy = self.menu || self.search.is_some() || self.switcher.is_some() || self.peek > 0 || (self.panel.is_some() && open.is_none());
        if let Some(o) = over.clone().filter(|o| !busy && self.muted.as_ref() != Some(&o.1)) {
            self.idle = 0;
            if open.as_ref() == Some(&o) {
                self.hover = None;
                return;
            }
            let n = self.hover.as_ref().filter(|h| (h.0, &h.1) == (o.0, &o.1)).map(|h| h.2 + 1).unwrap_or(1);
            // Pierwszy podgląd po chwili, a przesiadka na sąsiednią ikonę prawie od razu.
            if n >= if open.is_some() { 2 } else { 5 } {
                self.hover = None;
                self.open_preview(o.0, &o.1);
            } else {
                self.hover = Some((o.0, o.1, n));
            }
            return;
        }
        self.hover = None;
        if let (Some(_), Some(p)) = (&open, &self.panel) {
            let (c, rc) = (cursor(), rect(p.popup.hwnd));
            // Droga z ikony do podglądu też się liczy, żeby nie zniknął po drodze.
            let inside = c.x >= rc.left && c.x < rc.right && c.y >= rc.top && c.y < rc.bottom + (16.0 * p.popup.scale) as i32;
            self.idle = if inside { 0 } else { self.idle + 1 };
            if self.idle >= 4 {
                self.panel = None;
            }
        }
        if over.is_none() && self.panel.is_none() {
            self.hovering = false;
            unsafe {
                let _ = KillTimer(HWND(CTL.load(Relaxed) as _), T_HOVER);
            }
        }
    }

    /// Zwraca menu do pokazania: ma własną pętlę wiadomości, więc musi poczekać na oddanie `App`.
    fn panel_click(&mut self, x: f32, y: f32, middle: bool) -> Option<tray::Own> {
        if let Some(Panel { view: View::Tray(t), popup, .. }) = &mut self.panel {
            return match if middle { None } else { t.click(popup, x, y, false) } {
                Some(tray::Act::Menu(m)) => Some(m),
                Some(tray::Act::OldBar) => {
                    self.show_tray();
                    None
                }
                None => None,
            };
        }
        self.other_click(x, y, middle);
        None
    }

    fn other_click(&mut self, x: f32, y: f32, middle: bool) {
        let Some(Panel { view, bar, .. }) = &mut self.panel else { return };
        let bar = *bar;
        match view {
            View::Tray(_) => {}
            View::Ai => self.panel = None,
            View::Cal(c) => {
                let act = c.click(x, y);
                self.draw_panel();
                let uri = match act {
                    Some(calendar::Hit::Notify) => "ms-actioncenter:",
                    Some(calendar::Hit::Settings) => "ms-settings:dateandtime",
                    _ => return,
                };
                self.panel = None;
                apps::run(uri, "open", "");
            }
            View::Quick(q) => {
                let act = q.click(x, y);
                self.draw_panel();
                let Some(act) = act else { return };
                self.panel = None;
                match act {
                    quick::Act::Run(uri) => apps::run(uri, "open", ""),
                    quick::Act::Tray => self.toggle_tray(bar),
                    quick::Act::WinQuick => apps::run("ms-actioncenter:controlcenter/&showFooter=true", "open", ""),
                }
            }
            View::Preview(p) => match p.click(x, y, middle) {
                Some(preview::Out::Open(h)) => {
                    self.muted = Some(p.key.clone());
                    self.panel = None;
                    apps::activate(apps::hw(h));
                }
                Some(preview::Out::Close(h)) => unsafe {
                    let _ = PostMessageW(apps::hw(h), WM_CLOSE, WPARAM(0), LPARAM(0));
                },
                None => {}
            },
        }
    }
    fn click(&mut self, bar: usize, middle: bool) {
        let Some(hit) = self.bars[bar].hit() else { return };
        if !matches!(hit, Hit::Ai | Hit::Clock | Hit::Status | Hit::Tray) {
            self.panel = None;
        }
        let send = |c| {
            let _ = self.media.send(c);
        };
        match hit {
            Hit::Ram => taskman::open(taskman::View::Memory),
            Hit::Cpu => taskman::open(taskman::View::Cpu),
            Hit::Clock => self.toggle_cal(bar),
            Hit::Status => self.toggle_quick(bar),
            Hit::Music | Hit::Toggle => send(media::Cmd::Toggle),
            Hit::Prev => send(media::Cmd::Prev),
            Hit::Next => send(media::Cmd::Next),
            Hit::Start => self.toggle_search(),
            Hit::Ai => self.toggle_ai(bar),
            Hit::Tray => self.toggle_tray(bar),
            Hit::App(i) => {
                let Some(a) = self.apps.get(i) else { return };
                self.muted = (!a.wins.is_empty()).then(|| a.key.clone());
                if a.wins.is_empty() || middle {
                    return apps::run(&a.launch, "open", "");
                }
                // Kilka okien: kolejne kliknięcia przechodzą po nich. Jedno aktywne: minimalizuj.
                match a.wins.iter().position(|w| *w == self.fg) {
                    Some(_) if a.wins.len() == 1 => unsafe {
                        let _ = ShowWindowAsync(apps::hw(self.fg), SW_MINIMIZE);
                    },
                    Some(_) => apps::activate(apps::hw(*a.wins.last().unwrap())),
                    None => apps::activate(apps::hw(a.wins[0])),
                }
            }
        }
    }

    fn bar_index(&self, h: HWND) -> Option<usize> {
        self.bars.iter().position(|b| b.hwnd == h)
    }
}

// ---------- Autostart ----------

fn startup_link() -> Option<HSTRING> {
    unsafe {
        let p = SHGetKnownFolderPath(&FOLDERID_Startup, KF_FLAG_DEFAULT, None).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as _));
        Some(HSTRING::from(s? + "\\Wysepki.lnk"))
    }
}

fn has_autostart() -> bool {
    startup_link().is_some_and(|p| std::path::Path::new(&p.to_string()).exists())
}

fn toggle_autostart() {
    let Some(p) = startup_link() else { return };
    if has_autostart() {
        let _ = std::fs::remove_file(p.to_string());
        return;
    }
    let make = || -> Result<()> {
        unsafe {
            let l: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
            let exe = std::env::current_exe().map_err(|_| Error::from(E_FAIL))?;
            l.SetPath(&HSTRING::from(exe.as_os_str()))?;
            l.cast::<IPersistFile>()?.Save(&p, true)
        }
    };
    let _ = make();
}

// ---------- Menu pod prawym przyciskiem ----------

/// Menu ma własną pętlę wiadomości, więc nie wolno tu trzymać pożyczonego `App`.
fn context_menu(bar: usize) {
    let app = with(|a| {
        a.close_search();
        a.panel = None;
        a.menu = true;
        match a.bars.get(bar)?.hit() {
            Some(Hit::App(i)) => a.apps.get(i).cloned(),
            _ => None,
        }
    })
    .flatten();
    app_menu(app);
    with(|a| a.menu = false);
}

fn app_menu(app: Option<apps::App>) {
    unsafe {
        let Ok(m) = CreatePopupMenu() else { return };
        let add = |id: usize, s: &str, on: bool| {
            let _ = AppendMenuW(m, if on { MF_CHECKED } else { MF_STRING }, id, &HSTRING::from(s));
        };
        if let Some(a) = &app {
            add(1, &format!("Otwórz nowe okno: {}", a.name), false);
            if !a.wins.is_empty() {
                add(2, if a.wins.len() > 1 { "Zamknij wszystkie okna" } else { "Zamknij okno" }, false);
            }
        } else {
            add(3, "Pokaż zwykły pasek Windows", false);
            add(4, "Uruchamiaj razem z systemem", has_autostart());
            let _ = AppendMenuW(m, MF_SEPARATOR, 0, None);
            add(5, "Zamknij Wysepki", false);
        }
        let mut p = POINT::default();
        let _ = GetCursorPos(&mut p);
        let ctl = HWND(CTL.load(Relaxed) as _);
        let before = GetForegroundWindow();
        let _ = SetForegroundWindow(ctl);
        let id = TrackPopupMenu(m, TPM_RETURNCMD | TPM_BOTTOMALIGN | TPM_CENTERALIGN, p.x, p.y - 14, 0, ctl, None).0;
        let _ = DestroyMenu(m);
        // Oddaj klawiaturę oknu, w którym ktoś pisał, zamiast zostawiać ją niewidocznemu.
        if GetForegroundWindow() == ctl {
            let ours = !IsWindow(before).as_bool() || apps::class(before) == "Wysepki";
            let last = || with(|a| a.mru.iter().copied().find(|h| !IsIconic(apps::hw(*h)).as_bool())).flatten();
            if let Some(h) = if ours { last().map(apps::hw) } else { Some(before) } {
                let _ = SetForegroundWindow(h);
            }
        }
        match (id, app) {
            (1, Some(a)) => apps::run(&a.launch, "open", ""),
            (2, Some(a)) => {
                for w in a.wins {
                    let _ = PostMessageW(apps::hw(w), WM_CLOSE, WPARAM(0), LPARAM(0));
                }
            }
            (3, _) => {
                with(|a| a.show_tray());
            }
            (4, _) => toggle_autostart(),
            (5, _) => PostQuitMessage(0),
            _ => {}
        }
    }
}

/// Zastępcze menu ikony w zasobniku. Nic nie chowa samo z siebie, w tym paska.
fn tray_menu(o: tray::Own) {
    unsafe {
        let Ok(m) = CreatePopupMenu() else { return };
        if !o.open.is_empty() {
            let _ = AppendMenuW(m, MF_STRING, 1, &HSTRING::from(format!("Otwórz: {}", o.name)));
        }
        if !o.note.is_empty() {
            let _ = AppendMenuW(m, MF_GRAYED, 0, &HSTRING::from(o.note));
        }
        let _ = AppendMenuW(m, MF_SEPARATOR, 0, None);
        let _ = AppendMenuW(m, MF_STRING, 2, w!("Pokaż stary pasek Windows"));
        with(|a| a.menu = true);
        let (p, ctl) = (cursor(), HWND(CTL.load(Relaxed) as _));
        let _ = SetForegroundWindow(ctl);
        let id = TrackPopupMenu(m, TPM_RETURNCMD | TPM_RIGHTBUTTON, p.x, p.y, 0, ctl, None).0;
        let _ = DestroyMenu(m);
        with(|a| {
            a.menu = false;
            match id {
                1 => apps::run(&o.open, "open", ""),
                2 => a.show_tray(),
                // Panel został na ekranie: oddaj mu klawiaturę, żeby Esc i klik obok go zamykały.
                _ => {
                    if let Some(p) = &mut a.panel {
                        if let View::Tray(t) = &mut p.view {
                            t.settle();
                        }
                        let _ = SetForegroundWindow(p.popup.hwnd);
                    }
                }
            }
        });
    }
}

/// Prosi Windows o ciemne menu (funkcja 135 z uxtheme, używa jej też Eksplorator).
fn dark_menus() {
    unsafe {
        if let Ok(l) = LoadLibraryW(w!("uxtheme.dll")) {
            if let Some(f) = GetProcAddress(l, PCSTR(135 as *const u8)) {
                let f: unsafe extern "system" fn(i32) -> i32 = std::mem::transmute(f);
                f(2);
            }
        }
    }
}

// ---------- Okna ----------

pub fn cursor() -> POINT {
    let mut p = POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut p);
    }
    p
}

fn rect(h: HWND) -> RECT {
    let mut r = RECT::default();
    unsafe {
        let _ = GetWindowRect(h, &mut r);
    }
    r
}

fn xy(l: LPARAM) -> (i32, i32) {
    (l.0 as i16 as i32, (l.0 >> 16) as i16 as i32)
}

fn watch_leave(h: HWND) {
    let mut t = TRACKMOUSEEVENT {
        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
        dwFlags: TME_LEAVE,
        hwndTrack: h,
        dwHoverTime: 0,
    };
    unsafe {
        let _ = TrackMouseEvent(&mut t);
    }
}

fn on_ctl(m: u32, w: WPARAM, l: LPARAM) {
    match m {
        WM_TIMER => match w.0 {
            T_TICK => {
                with(|a| {
                    a.tick();
                    a.sync_eq();
                });
            }
            T_ANIM => {
                with(|a| a.anim_step());
            }
            T_LOOSE => {
                with(|a| a.loose_step());
            }
            T_HOVER => {
                with(|a| a.hover_step());
            }
            _ => {
                with(|a| {
                    a.frame = a.frame.wrapping_add(1);
                    let p = a.sys.peak();
                    for b in &mut a.bars {
                        b.beat(p, a.frame);
                    }
                });
            }
        },
        M_SEARCH => {
            with(|a| a.toggle_search());
        }
        M_SW_KEY => {
            with(|a| a.switch_key(w.0 as u16, l.0 != 0));
        }
        M_SW_COMMIT => {
            with(|a| a.switch_commit());
        }
        M_SW_CANCEL => {
            with(|a| a.switcher = None);
        }
        M_SOUND => {
            with(|a| {
                let out = sound::STATE.lock().unwrap().as_ref().and_then(|s| s.outputs.iter().find(|d| d.default).map(|d| d.id.clone()));
                if let Some(id) = out.filter(|id| *id != a.output) {
                    a.output = id;
                    a.sys.reopen_audio();
                }
                a.sys.read_volume();
                if let Some(Panel { view: View::Quick(q), .. }) = &mut a.panel {
                    q.sync_sound();
                    a.draw_panel();
                }
                a.redraw();
            });
        }
        M_NET => {
            with(|a| {
                if let Some(Panel { view: View::Quick(q), .. }) = &mut a.panel {
                    q.sync_net();
                    a.draw_panel();
                }
            });
        }
        M_TRAY => {
            with(|a| {
                if let Some(Panel { view: View::Tray(t), .. }) = &mut a.panel {
                    t.sync();
                    a.draw_panel();
                }
            });
        }
        M_PANEL_OFF => {
            with(|a| {
                let Some(p) = a.panel.as_mut().filter(|p| p.popup.hwnd.0 as usize == w.0) else { return };
                if let View::Tray(t) = &mut p.view {
                    if t.loosen() {
                        unsafe { SetTimer(HWND(CTL.load(Relaxed) as _), T_LOOSE, 40, None) };
                        return;
                    }
                }
                a.panel = None;
            });
        }
        M_MEDIA => {
            with(|a| {
                a.sync_eq();
                a.redraw();
            });
        }
        M_ICON => {
            with(|a| {
                a.draw_search(false);
                a.draw_panel();
                if let Some(s) = &mut a.switcher {
                    s.draw(&a.g, &a.icons);
                }
                a.redraw();
            });
        }
        M_INDEX => {
            with(|a| a.draw_search(true));
        }
        M_AI => {
            with(|a| {
                if matches!(&a.panel, Some(Panel { view: View::Ai, .. })) {
                    a.draw_panel();
                }
                a.redraw();
            });
        }
        M_FG => {
            with(|a| {
                a.refresh();
                a.redraw();
            });
        }
        M_DEACT => {
            with(|a| a.close_search());
        }
        M_RELAYOUT => {
            with(|a| {
                a.close_search();
                a.switcher = None;
                a.panel = None;
                a.build_bars();
            });
        }
        WM_DISPLAYCHANGE => post(M_RELAYOUT, 0, 0),
        WM_SETTINGCHANGE if w.0 as u32 == SPI_SETDESKWALLPAPER.0 => {
            with(|a| {
                a.reload_wall();
                a.redraw();
            });
        }
        WM_CLOSE => unsafe { PostQuitMessage(0) },
        // Zero oznacza, że ktoś anulował wylogowanie: działamy dalej.
        WM_ENDSESSION if w.0 != 0 => unsafe { PostQuitMessage(0) },
        _ => {}
    }
}

fn on_bar(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> Option<()> {
    let i = with(|a| a.bar_index(h))??;
    match m {
        WM_MOUSEMOVE => {
            with(|a| {
                let b = &mut a.bars[i];
                let before = b.hit();
                if b.mouse.is_none() {
                    watch_leave(h);
                }
                let (x, y) = xy(l);
                b.mouse = Some((x as f32 / b.scale, y as f32 / b.scale));
                let (now, icon) = (b.hit(), matches!(b.hit(), Some(Hit::App(_))));
                if icon && !a.hovering {
                    a.hovering = true;
                    unsafe { SetTimer(HWND(CTL.load(Relaxed) as _), T_HOVER, 80, None) };
                }
                if now != before {
                    a.redraw();
                }
            });
        }
        WM_MOUSELEAVE => {
            with(|a| {
                a.bars[i].mouse = None;
                a.redraw();
            });
        }
        WM_LBUTTONUP | WM_MBUTTONUP => {
            with(|a| a.click(i, m == WM_MBUTTONUP));
        }
        WM_RBUTTONUP => context_menu(i),
        WM_MOUSEWHEEL => {
            with(|a| {
                if matches!(a.bars[i].hit(), Some(Hit::Status | Hit::Clock | Hit::Music)) {
                    let d = (w.0 >> 16) as i16 as f32 / 120.0;
                    a.sys.change_volume(d * 0.02);
                    a.redraw();
                }
            });
        }
        _ => return None,
    }
    Some(())
}

fn on_search(m: u32, w: WPARAM, l: LPARAM) -> Option<()> {
    use search::Do;
    match m {
        WM_ACTIVATE if w.0 & 0xffff == 0 => post(M_DEACT, 0, 0),
        WM_CHAR => {
            // Znaki spoza BMP (emoji) pomijamy; polskie litery mieszczą się w jednym kodzie.
            let c = char::from_u32(w.0 as u32)?;
            with(|a| {
                if let Some(s) = &mut a.search {
                    s.char(c);
                }
                a.draw_search(true);
            });
        }
        WM_KEYDOWN => {
            let down = |k: VIRTUAL_KEY| unsafe { GetKeyState(k.0 as i32) } < 0;
            let (ctrl, shift) = (down(VK_CONTROL), down(VK_SHIFT));
            let vk = VIRTUAL_KEY(w.0 as u16);
            with(|a| {
                let cur = a.search.as_ref().and_then(|s| s.current().cloned());
                match vk {
                    VK_ESCAPE => a.close_search(),
                    VK_DOWN | VK_UP | VK_TAB => {
                        if let Some(s) = &mut a.search {
                            s.step(if vk == VK_UP || (vk == VK_TAB && shift) { -1 } else { 1 });
                        }
                        a.draw_search(false);
                    }
                    VK_RETURN => {
                        if let Some(i) = cur {
                            let admin = ctrl && shift && i.kind == search::Kind::App;
                            a.perform(if admin { Do::Admin(i) } else { Do::Open(i) });
                        }
                    }
                    VK_O if ctrl => {
                        if let Some(i) = cur {
                            if matches!(i.kind, search::Kind::App | search::Kind::File | search::Kind::Folder) {
                                a.perform(Do::Location(i));
                            }
                        }
                    }
                    _ => {}
                }
            });
        }
        WM_MOUSEMOVE => {
            with(|a| {
                if let Some(s) = &mut a.search {
                    let (x, y) = xy(l);
                    let p = (x as f32 / s.popup.scale, y as f32 / s.popup.scale);
                    // Pierwszy ruch tylko zapamiętujemy: okno mogło wyskoczyć pod kursorem.
                    let real = s.popup.mouse.is_some_and(|q| q != p);
                    s.popup.mouse = Some(p);
                    if real {
                        s.hover(p.0, p.1);
                        s.draw(&a.g, &a.icons);
                    }
                }
            });
        }
        WM_LBUTTONUP => {
            with(|a| {
                let (x, y) = xy(l);
                let d = a.search.as_ref().and_then(|s| s.click(x as f32 / s.popup.scale, y as f32 / s.popup.scale));
                if let Some(d) = d {
                    a.perform(d);
                }
            });
        }
        _ => return None,
    }
    Some(())
}

fn on_panel(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> Option<()> {
    let at = |p: &Panel| {
        let (x, y) = xy(l);
        (x as f32 / p.popup.scale, y as f32 / p.popup.scale)
    };
    match m {
        // Wysyłane synchronicznie, także gdy App jest zajęte, więc tylko zostawiamy wiadomość.
        WM_ACTIVATE if w.0 & 0xffff == 0 => post(M_PANEL_OFF, h.0 as usize, 0),
        WM_MOUSEMOVE => {
            with(|a| {
                let Some(p) = &mut a.panel else { return };
                let c = at(p);
                if p.popup.mouse == Some(c) {
                    return;
                }
                if p.popup.mouse.is_none() {
                    watch_leave(h);
                }
                let old = p.popup.mouse.replace(c);
                match &mut p.view {
                    View::Ai => return,
                    View::Preview(v) if v.hot(old) == v.hot(Some(c)) => return,
                    View::Tray(t) if t.hot(old) == t.hot(Some(c)) => return,
                    View::Quick(q) => q.moved(c.0),
                    _ => {}
                }
                a.draw_panel();
            });
        }
        WM_MOUSELEAVE => {
            with(|a| {
                if let Some(p) = &mut a.panel {
                    p.popup.mouse = None;
                }
                a.draw_panel();
            });
        }
        WM_LBUTTONDOWN => {
            with(|a| {
                let Some(p) = &mut a.panel else { return };
                let c = at(p);
                if let View::Quick(q) = &mut p.view {
                    q.press(c.0, c.1);
                    if q.dragging() {
                        // Suwak ma reagować także wtedy, gdy kursor wyjedzie poza okno.
                        unsafe { SetCapture(h) };
                        a.draw_panel();
                    }
                }
            });
        }
        WM_LBUTTONUP | WM_MBUTTONUP => {
            let menu = with(|a| {
                let c = at(a.panel.as_ref()?);
                a.panel_click(c.0, c.1, m == WM_MBUTTONUP)
            });
            unsafe {
                let _ = ReleaseCapture();
            }
            if let Some(Some(o)) = menu {
                tray_menu(o);
            }
        }
        WM_RBUTTONUP => {
            let act = with(|a| {
                let Some(Panel { view: View::Tray(t), popup, .. }) = &mut a.panel else { return None };
                let (x, y) = xy(l);
                t.click(popup, x as f32 / popup.scale, y as f32 / popup.scale, true)
            });
            if let Some(Some(tray::Act::Menu(o))) = act {
                tray_menu(o);
            }
        }
        WM_CAPTURECHANGED => {
            with(|a| {
                if let Some(Panel { view: View::Quick(q), .. }) = &mut a.panel {
                    q.drop_slider();
                }
            });
        }
        WM_MOUSEWHEEL => {
            with(|a| {
                let d = (w.0 >> 16) as i16 as f32 / 120.0;
                let Some(p) = &mut a.panel else { return };
                match &mut p.view {
                    View::Cal(c) => c.scroll(if d > 0.0 { -1 } else { 1 }),
                    View::Quick(q) => q.wheel(d, p.popup.mouse),
                    View::Tray(t) => t.wheel(d > 0.0),
                    _ => return,
                }
                a.draw_panel();
            });
        }
        WM_KEYDOWN => {
            with(|a| {
                let vk = VIRTUAL_KEY(w.0 as u16);
                if vk == VK_ESCAPE {
                    a.panel = None;
                } else if let Some(Panel { view: View::Cal(c), .. }) = &mut a.panel {
                    c.key(vk);
                    a.draw_panel();
                }
            });
        }
        _ => return None,
    }
    Some(())
}

fn on_switch(m: u32, l: LPARAM) -> Option<()> {
    if m != WM_MOUSEMOVE && m != WM_LBUTTONUP {
        return None;
    }
    with(|a| {
        let s = a.switcher.as_mut()?;
        let (x, y) = xy(l);
        let p = (x as f32 / s.popup.scale, y as f32 / s.popup.scale);
        let real = s.popup.mouse.is_some_and(|q| q != p);
        s.popup.mouse = Some(p);
        let k = s.at(p.0, p.1)?;
        if m == WM_LBUTTONUP {
            s.sel = k;
            hooks::SWITCHING.store(false, Relaxed);
            a.switch_commit();
        } else if real && k != s.sel {
            s.sel = k;
            s.draw(&a.g, &a.icons);
        }
        Some(())
    });
    Some(())
}

unsafe extern "system" fn wndproc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    let done = match GetWindowLongPtrW(h, GWLP_USERDATA) {
        K_CTL => {
            on_ctl(m, w, l);
            // Alt+F4 trafiające w niewidoczne okno sterujące nie może zamknąć programu.
            if m == WM_CLOSE || (m == WM_SYSCOMMAND && w.0 & 0xfff0 == SC_CLOSE as usize) {
                return LRESULT(0);
            }
            None
        }
        K_BAR => on_bar(h, m, w, l),
        K_SEARCH => on_search(m, w, l),
        K_SWITCH => on_switch(m, l),
        K_PANEL => on_panel(h, m, w, l),
        _ => None,
    };
    if done.is_some() {
        return LRESULT(0);
    }
    if m == WM_MOUSEACTIVATE && GetWindowLongPtrW(h, GWLP_USERDATA) != K_SEARCH {
        return LRESULT(MA_NOACTIVATE as isize);
    }
    DefWindowProcW(h, m, w, l)
}

unsafe extern "system" fn on_foreground(_: HWINEVENTHOOK, _: u32, _: HWND, _: i32, _: i32, _: u32, _: u32) {
    post(M_FG, 0, 0);
}

fn run(keep: bool) -> Result<()> {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        com_init(true);
        dark_menus();
        let inst = GetModuleHandleW(None)?;
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: inst.into(),
            lpszClassName: w!("Wysepki"),
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            ..Default::default()
        });
        let ctl = CreateWindowExW(
            WS_EX_TOOLWINDOW,
            w!("Wysepki"),
            w!("WysepkiSterowanie"),
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            inst,
            None,
        )?;
        SetWindowLongPtrW(ctl, GWLP_USERDATA, K_CTL);
        CTL.store(ctl.0 as isize, Relaxed);

        let app = App::new(keep)?;
        APP.with(|a| *a.borrow_mut() = Some(app));
        if !keep {
            taskbar::spawn_guard();
            taskbar::hide();
        }
        hooks::start();
        tray::start();
        ai::start();
        search::index_apps();
        SetTimer(ctl, T_TICK, 1000, None);
        SetWinEventHook(
            EVENT_SYSTEM_FOREGROUND,
            EVENT_SYSTEM_FOREGROUND,
            None,
            Some(on_foreground),
            0,
            0,
            WINEVENT_OUTOFCONTEXT,
        );
        post(M_FG, 0, 0);

        let mut m = MSG::default();
        while GetMessageW(&mut m, None, 0, 0).0 > 0 {
            let _ = TranslateMessage(&m);
            DispatchMessageW(&m);
        }
        APP.with(|a| a.borrow_mut().take());
    }
    Ok(())
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let is = |s: &str| args.iter().any(|a| a == s);
    if args.first().is_some_and(|a| a == "--guard") {
        return taskbar::guard(args.get(1).and_then(|p| p.parse().ok()).unwrap_or(0));
    }
    if is("--restore") {
        return taskbar::show();
    }
    unsafe {
        let old = FindWindowW(w!("Wysepki"), w!("WysepkiSterowanie"));
        if is("--stop") {
            if let Ok(h) = old {
                let _ = PostMessageW(h, WM_CLOSE, WPARAM(0), LPARAM(0));
            }
            return taskbar::show();
        }
        let _mutex = CreateMutexW(None, true, w!("Local\\WysepkiJedna"));
        if GetLastError() == ERROR_ALREADY_EXISTS {
            return;
        }
        std::panic::set_hook(Box::new(|i| {
            taskbar::show();
            if let Some(p) = data_file() {
                let _ = std::fs::write(p.with_file_name("blad.txt"), i.to_string());
            }
        }));
        let _ = run(is("--keep"));
        taskbar::show();
    }
}

#[cfg(test)]
mod tests {
    use super::search::{calc, fold};

    #[test]
    fn rachunki() {
        for (q, a) in [
            ("2+2*2", "6"),
            ("18% z 240", "43,2"),
            ("18% of 240", "43,2"),
            ("(3,5+1)^2", "20,25"),
            ("-3+5", "2"),
            ("10/4", "2,5"),
            ("0,1+0,2", "0,3"),
        ] {
            assert_eq!(calc(q).as_deref(), Some(a), "{q}");
        }
        for q in ["chrome", "2026", "1/0", "2+", "windows 11", "7-zip"] {
            assert_eq!(calc(q), None, "{q}");
        }
    }

    #[test]
    fn ogonki() {
        assert_eq!(fold("Żółć ŁĄKA"), "zolc laka");
    }
}
