//! Aplikacje w tle, czyli zasobnik z własnym wyglądem.
//!
//! Programy zgłaszają swoje ikony, wysyłając wiadomość do pierwszego znalezionego okna klasy
//! „Shell_TrayWnd". Stawiamy takie okno przed oknem Eksploratora, zapamiętujemy ikony i podajemy
//! wszystko dalej, więc stary pasek działa bez zmian. Gdy nasze okno znika, wszystko wraca samo.

use crate::gfx::*;
use crate::*;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering::Relaxed};
use std::sync::Mutex;
use std::time::Instant;
use windows::Win32::System::Diagnostics::ToolHelp::*;
use windows::Win32::System::Registry::*;
use windows::Win32::System::Threading::*;

/// Tytuł, po którym odróżniamy nasze okno od okna Eksploratora (tamto nie ma tytułu).
pub const TITLE: PCWSTR = w!("WysepkiZasobnik");

/// NOTIFYICONDATAW w układzie, w jakim shell32 wysyła je między procesami (uchwyty 32-bitowe).
#[repr(C)]
#[derive(Clone, Copy)]
struct Nid {
    size: u32,
    hwnd: u32,
    uid: u32,
    flags: u32,
    callback: u32,
    icon: u32,
    tip: [u16; 128],
    state: u32,
    state_mask: u32,
    info: [u16; 256],
    version: u32,
    info_title: [u16; 64],
    info_flags: u32,
    guid: [u8; 16],
    balloon: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Notify {
    magic: u32,
    message: u32,
    nid: Nid,
}

/// Pytanie Shell_NotifyIconGetRect: gdzie na ekranie jest ikona.
#[repr(C)]
#[derive(Clone, Copy)]
struct Where {
    magic: u32,
    message: u32,
    size: u32,
    pad: u32,
    hwnd: u32,
    uid: u32,
    guid: [u8; 16],
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Id {
    hwnd: isize,
    uid: u32,
    guid: [u8; 16],
}

impl Id {
    /// Ikona z GUID-em zachowuje tożsamość nawet po zmianie okna. Gdy program raz poda GUID,
    /// a raz nie, rozstrzyga okno z numerem.
    fn same(&self, o: &Id) -> bool {
        if self.guid != [0; 16] && o.guid != [0; 16] {
            self.guid == o.guid
        } else {
            self.hwnd == o.hwnd && self.uid == o.uid
        }
    }
}

#[derive(Clone)]
pub struct Icon {
    id: Id,
    pid: u32,
    callback: u32,
    version: u32,
    hidden: bool,
    img: Option<Img>,
    tip: String,
    /// Opis programu; None, dopóki go nie sprawdziliśmy.
    desc: Option<String>,
    exe: String,
}

static ICONS: Mutex<Vec<Icon>> = Mutex::new(vec![]);
/// Panel jest otwarty, więc warto mu mówić o zmianach.
static OPEN: AtomicBool = AtomicBool::new(false);
static REAL: AtomicIsize = AtomicIsize::new(0);
/// Miejsce ostatnio klikniętej ikony – przy nim programy ustawiają swoje menu i okienka.
/// Ważne krótko, żeby później kliknięcie na starym pasku dostało już jego współrzędne.
static SPOT: Mutex<Option<(Id, RECT, Instant)>> = Mutex::new(None);

const NAME_ICONS: u32 = WM_APP + 1;
/// Zabezpieczenia Windows: ikona systemowa, która nie mówi, dokąd odsyłać kliknięcia.
const DEFENDER: [u8; 16] = [0xDC, 0xE2, 0x82, 0xBA, 0x05, 0xF4, 0xAD, 0x47, 0xB0, 0x32, 0xCF, 0x0F, 0xAA, 0x0E, 0x39, 0x33];

impl Icon {
    fn new(id: Id, pid: u32) -> Icon {
        let (img, desc) = (None, None);
        Icon { id, pid, callback: 0, version: 0, hidden: false, img, tip: String::new(), desc, exe: String::new() }
    }
}

fn text(b: &[u16]) -> String {
    String::from_utf16_lossy(&b[..b.iter().position(|c| *c == 0).unwrap_or(b.len())]).trim().to_string()
}

/// Kopiuje strukturę z bufora obcego procesu; brakujący koniec zostaje wyzerowany.
unsafe fn read<T: Copy>(c: &COPYDATASTRUCT, least: usize) -> Option<T> {
    let n = c.cbData as usize;
    if c.lpData.is_null() || n < least {
        return None;
    }
    let mut out = std::mem::MaybeUninit::<T>::zeroed();
    std::ptr::copy_nonoverlapping(c.lpData as *const u8, out.as_mut_ptr() as *mut u8, n.min(std::mem::size_of::<T>()));
    Some(out.assume_init())
}

fn handle(h: u32) -> isize {
    h as i32 as isize
}

/// Głośność, sieć i zasilanie Eksploratora – te mamy już na pasku.
fn built_in(guid: &[u8; 16]) -> bool {
    guid[1..4] == [0xAE, 0x20, 0x78] && matches!(guid[0], 0x73..=0x76)
}

/// Zwraca true, jeśli zgłoszenie dotyczyło ikony, którą znamy.
fn on_notify(n: &Notify) -> bool {
    let d = &n.nid;
    let id = Id { hwnd: handle(d.hwnd), uid: d.uid, guid: if d.flags & 32 != 0 { d.guid } else { [0; 16] } };
    if built_in(&id.guid) {
        return false;
    }
    // Obraz kopiujemy od razu: po powrocie program może zniszczyć ikonę.
    let img = (d.flags & 2 != 0 && d.icon != 0).then(|| images::from_icon(HICON(handle(d.icon) as *mut _))).flatten();
    let mut all = ICONS.lock().unwrap();
    let at = all.iter().position(|i| i.id.same(&id));
    match n.message {
        2 => {
            let Some(i) = at else { return false };
            all.remove(i);
        }
        4 => {
            let Some(i) = at else { return false };
            all[i].version = d.version;
        }
        0 | 1 => {
            // Zmiana nieznanej ikony wystarczy, żeby ją poznać, o ile wiadomo, dokąd odsyłać kliknięcia.
            if at.is_none() && n.message == 1 && d.flags & 1 == 0 {
                return false;
            }
            let i = at.unwrap_or_else(|| {
                let mut pid = 0;
                unsafe { GetWindowThreadProcessId(apps::hw(id.hwnd), Some(&mut pid)) };
                all.push(Icon::new(id, pid));
                all.len() - 1
            });
            let x = &mut all[i];
            x.id.hwnd = id.hwnd;
            if d.flags & 1 != 0 {
                x.callback = d.callback;
            }
            if img.is_some() {
                x.img = img;
            }
            if d.flags & 4 != 0 {
                x.tip = text(&d.tip);
            }
            if d.flags & 8 != 0 && d.state_mask & 1 != 0 {
                x.hidden = d.state & 1 != 0;
            }
        }
        _ => return at.is_some(),
    }
    drop(all);
    if OPEN.load(Relaxed) {
        post(M_TRAY, 0, 0);
    }
    true
}

fn exe_of(pid: u32) -> String {
    unsafe {
        let Ok(p) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else { return String::new() };
        let mut b = [0u16; 1024];
        let mut n = b.len() as u32;
        let ok = QueryFullProcessImageNameW(p, PROCESS_NAME_WIN32, PWSTR(b.as_mut_ptr()), &mut n).is_ok();
        let _ = CloseHandle(p);
        if ok { String::from_utf16_lossy(&b[..n as usize]) } else { String::new() }
    }
}

/// Nazwy sprawdzamy już po odpowiedzi programowi, bo pytanie powłoki chwilę trwa.
fn name_icons() {
    loop {
        let next = ICONS.lock().unwrap().iter().find(|i| i.desc.is_none()).map(|i| (i.id, i.pid));
        let Some((id, pid)) = next else { break };
        let exe = exe_of(pid);
        let desc = if exe.is_empty() { String::new() } else { apps::exe_name(&exe) };
        let mut all = ICONS.lock().unwrap();
        if let Some(i) = all.iter_mut().find(|i| i.id == id) {
            i.desc = Some(desc);
            i.exe = exe;
        }
    }
    remember();
    if OPEN.load(Relaxed) {
        post(M_TRAY, 0, 0);
    }
}

// ---------- Ikony, które się nie zgłosiły ----------
//
// Część programów nie zgłasza ikony ponownie. Windows wie jednak, że ją mają, i potrafi to potwierdzić.
// Nie zdradza tylko, jaką wiadomością odsyłać kliknięcia, więc tę zapamiętujemy, gdy raz ją zobaczymy.

fn hex(g: &[u8; 16]) -> String {
    g.iter().map(|b| format!("{b:02x}")).collect()
}

fn memory_file() -> Option<std::path::PathBuf> {
    Some(std::env::current_exe().ok()?.with_file_name("zasobnik.txt"))
}

/// Wiersze „klucz = wiadomość wersja".
fn load_memory() -> HashMap<String, (u32, u32)> {
    let t = memory_file().and_then(|p| std::fs::read_to_string(p).ok()).unwrap_or_default();
    t.lines()
        .filter_map(|l| {
            let (k, v) = l.rsplit_once(" = ")?;
            let (c, n) = v.split_once(' ')?;
            Some((k.to_string(), (c.parse().ok()?, n.parse().ok()?)))
        })
        .collect()
}

fn memory_key(exe: &str, id: &Id) -> String {
    // Sama nazwa pliku, bo folder części programów zmienia się z każdą aktualizacją.
    let file = exe.rsplit('\\').next().unwrap_or("").to_lowercase();
    if id.guid != [0; 16] { hex(&id.guid) } else { format!("{file}|{}", id.uid) }
}

fn remember() {
    let mut m = load_memory();
    let mut new = false;
    for i in ICONS.lock().unwrap().iter() {
        // Numery od 0xC000 są przydzielane na nowo w każdej sesji, więc nie ma czego zapamiętywać.
        if (1..0xC000).contains(&i.callback) && !(i.exe.is_empty() && i.id.guid == [0; 16]) {
            let v = (i.callback, i.version);
            new |= m.insert(memory_key(&i.exe, &i.id), v) != Some(v);
        }
    }
    if let (true, Some(p)) = (new, memory_file()) {
        let t: String = m.iter().map(|(k, v)| format!("{k} = {} {}\n", v.0, v.1)).collect();
        let _ = std::fs::write(p, t);
    }
}

struct Entry {
    path: String,
    uid: u32,
    guid: [u8; 16],
    tip: String,
}

unsafe fn reg_text(k: HKEY, name: PCWSTR) -> String {
    let mut b = [0u16; 1024];
    let mut n = std::mem::size_of_val(&b) as u32;
    let e = RegGetValueW(k, None, name, RRF_RT_REG_SZ, None, Some(b.as_mut_ptr() as _), Some(&mut n));
    if e.is_ok() { text(&b) } else { String::new() }
}

/// Wszystkie ikony, jakie Windows kiedykolwiek widział.
fn registry() -> Vec<Entry> {
    let mut out = vec![];
    unsafe {
        let mut root = HKEY::default();
        if RegOpenKeyExW(HKEY_CURRENT_USER, w!("Control Panel\\NotifyIconSettings"), 0, KEY_READ, &mut root).is_err() {
            return out;
        }
        for i in 0.. {
            let mut name = [0u16; 256];
            let mut n = name.len() as u32;
            if RegEnumKeyExW(root, i, PWSTR(name.as_mut_ptr()), &mut n, None, PWSTR::null(), None, None).is_err() {
                break;
            }
            let mut k = HKEY::default();
            if RegOpenKeyExW(root, PCWSTR(name.as_ptr()), 0, KEY_READ, &mut k).is_err() {
                continue;
            }
            let mut uid = [0u32; 2];
            let mut size = 8u32;
            let _ = RegGetValueW(k, None, w!("UID"), RRF_RT_ANY, None, Some(uid.as_mut_ptr() as _), Some(&mut size));
            let g = reg_text(k, w!("IconGuid"));
            let guid = if g.is_empty() { None } else { CLSIDFromString(&HSTRING::from(g)).ok() };
            // Ścieżka bywa zapisana jako „{identyfikator folderu}\reszta"; do porównania starczy reszta.
            let path = reg_text(k, w!("ExecutablePath"));
            let path = if path.starts_with('{') { path.split_once('}').map(|x| x.1.to_string()).unwrap_or_default() } else { path };
            let tip = reg_text(k, w!("InitialTooltip"));
            let _ = RegCloseKey(k);
            if !path.is_empty() {
                let guid = guid.map(|g| std::mem::transmute::<GUID, [u8; 16]>(g)).unwrap_or_default();
                out.push(Entry { path: path.to_lowercase(), uid: uid[0], guid, tip });
            }
        }
        let _ = RegCloseKey(root);
    }
    out
}

/// Czy Windows ma teraz taką ikonę w zasobniku.
fn exists(id: &Id) -> bool {
    let q = NOTIFYICONIDENTIFIER {
        cbSize: std::mem::size_of::<NOTIFYICONIDENTIFIER>() as u32,
        hWnd: apps::hw(id.hwnd),
        uID: id.uid,
        guidItem: unsafe { std::mem::transmute::<[u8; 16], GUID>(id.guid) },
    };
    unsafe { Shell_NotifyIconGetRect(&q) }.is_ok()
}

/// Okna podanych procesów, także te ukryte, które służą tylko do odbierania wiadomości.
fn windows_of(pids: &[u32]) -> Vec<(u32, isize)> {
    unsafe extern "system" fn each(h: HWND, l: LPARAM) -> BOOL {
        (*(l.0 as *mut Vec<isize>)).push(h.0 as isize);
        TRUE
    }
    let mut all: Vec<isize> = vec![];
    unsafe {
        let _ = EnumWindows(Some(each), LPARAM(&mut all as *mut _ as isize));
        let mut prev = HWND::default();
        while let Ok(h) = FindWindowExW(HWND_MESSAGE, prev, None, None) {
            if h.is_invalid() || all.len() > 20_000 {
                break;
            }
            all.push(h.0 as isize);
            prev = h;
        }
        all.into_iter()
            .filter_map(|h| {
                let mut p = 0;
                GetWindowThreadProcessId(apps::hw(h), Some(&mut p));
                pids.contains(&p).then_some((p, h))
            })
            .collect()
    }
}

fn processes() -> Vec<(u32, String)> {
    let mut out = vec![];
    unsafe {
        let Ok(h) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return out };
        let mut e = PROCESSENTRY32W { dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut more = Process32FirstW(h, &mut e).is_ok();
        while more {
            out.push((e.th32ProcessID, text(&e.szExeFile).to_lowercase()));
            more = Process32NextW(h, &mut e).is_ok();
        }
        let _ = CloseHandle(h);
    }
    out
}

/// Szuka ikon, które Windows ma, a my nie. Działa we własnym wątku, bo pyta też nasze okno zasobnika.
fn discover() {
    static BUSY: AtomicBool = AtomicBool::new(false);
    if BUSY.swap(true, Relaxed) {
        return;
    }
    let _ = std::thread::Builder::new().stack_size(256 * 1024).spawn(|| {
        com_init(true);
        let list = registry();
        let running = processes();
        let mut found = false;
        for e in list.iter().filter(|e| !built_in(&e.guid)) {
            let file = e.path.rsplit('\\').next().unwrap_or("");
            let pids: Vec<(u32, String)> = running
                .iter()
                .filter(|p| p.1 == file)
                .map(|p| (p.0, exe_of(p.0)))
                // Pustą ścieżkę mają procesy chronione; zgodność samej nazwy pliku musi wystarczyć.
                .filter(|p| p.1.is_empty() || p.1.to_lowercase().ends_with(&e.path))
                .collect();
            let known = |hwnds: &[u32]| {
                ICONS.lock().unwrap().iter().any(|i| {
                    if e.guid != [0; 16] { i.id.guid == e.guid } else { i.id.uid == e.uid && hwnds.contains(&i.pid) }
                })
            };
            let ids: Vec<u32> = pids.iter().map(|p| p.0).collect();
            if pids.is_empty() || known(&ids) {
                continue;
            }
            let wins = windows_of(&ids);
            let hit = if e.guid != [0; 16] {
                let id = Id { hwnd: 0, uid: 0, guid: e.guid };
                exists(&id).then(|| wins.first().map(|w| (w.0, Id { hwnd: w.1, ..id }))).flatten()
            } else {
                wins.iter().map(|w| (w.0, Id { hwnd: w.1, uid: e.uid, guid: [0; 16] })).find(|x| exists(&x.1))
            };
            let Some((pid, id)) = hit else { continue };
            let exe = pids.iter().find(|p| p.0 == pid).map(|p| p.1.clone()).unwrap_or_default();
            let mut x = Icon::new(id, pid);
            (x.callback, x.version) = load_memory().get(&memory_key(&exe, &id)).copied().unwrap_or_default();
            x.tip = e.tip.clone();
            x.desc = Some(if exe.is_empty() { String::new() } else { apps::exe_name(&exe) });
            x.exe = exe;
            let mut all = ICONS.lock().unwrap();
            // W międzyczasie program mógł zgłosić się sam.
            if !all.iter().any(|i| i.id.same(&id)) {
                all.push(x);
                found = true;
            }
        }
        BUSY.store(false, Relaxed);
        if found && OPEN.load(Relaxed) {
            post(M_TRAY, 0, 0);
        }
        unsafe { CoUninitialize() };
    });
}

// ---------- Okno udające pasek zadań ----------

fn find_real(own: HWND) -> HWND {
    unsafe {
        let mut prev = HWND::default();
        while let Ok(h) = FindWindowExW(None, prev, w!("Shell_TrayWnd"), None) {
            if h.is_invalid() {
                break;
            }
            if h != own {
                return h;
            }
            prev = h;
        }
        HWND::default()
    }
}

/// Przekazuje wiadomość Eksploratorowi i oddaje jego odpowiedź.
unsafe fn forward(m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    let real = apps::hw(REAL.load(Relaxed));
    let mut out = 0usize;
    if !real.is_invalid() {
        SendMessageTimeoutW(real, m, w, l, SMTO_ABORTIFHUNG, 1500, Some(&mut out));
    }
    LRESULT(out as isize)
}

unsafe extern "system" fn host(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match m {
        WM_COPYDATA if l.0 != 0 => {
            let c = &*(l.0 as *const COPYDATASTRUCT);
            if c.dwData == 1 {
                let known = read::<Notify>(c, 32).is_some_and(|n| on_notify(&n));
                if known {
                    let _ = PostMessageW(h, NAME_ICONS, WPARAM(0), LPARAM(0));
                }
                let r = forward(m, w, l);
                return if known { LRESULT(1) } else { r };
            }
            if c.dwData == 3 {
                if let Some(q) = read::<Where>(c, 24) {
                    let id = Id { hwnd: handle(q.hwnd), uid: q.uid, guid: q.guid };
                    let spot = SPOT.lock().unwrap().filter(|s| s.0.same(&id) && s.2.elapsed().as_secs() < 10);
                    if let Some((_, a, _)) = spot {
                        // Pierwsze pytanie dotyczy rogu, drugie rozmiaru (sprawdzone z prawdziwym shell32).
                        let (x, y) = if q.message == 2 { (a.right - a.left, a.bottom - a.top) } else { (a.left, a.top) };
                        return LRESULT(pack(x, y));
                    }
                }
            }
            forward(m, w, l)
        }
        WM_TIMER if w.0 == 2 => {
            // Programy miały chwilę, żeby zgłosić się same.
            let _ = KillTimer(h, 2);
            discover();
            LRESULT(0)
        }
        WM_TIMER => {
            keep_first(h);
            LRESULT(0)
        }
        NAME_ICONS => {
            name_icons();
            LRESULT(0)
        }
        WM_CLOSE => LRESULT(0),
        WM_WINDOWPOSCHANGING if l.0 != 0 => {
            // Gry i odtwarzacze pokazują pasek zadań po wyjściu z pełnego ekranu, a trafiają na nas.
            (*(l.0 as *mut WINDOWPOS)).flags &= !SWP_SHOWWINDOW;
            LRESULT(0)
        }
        // Polecenia dla paska zadań, które ktoś wysyła do pierwszego znalezionego okna.
        WM_COMMAND | WM_USER..=0x7FFF => {
            let _ = PostMessageW(apps::hw(REAL.load(Relaxed)), m, w, l);
            LRESULT(0)
        }
        _ => DefWindowProcW(h, m, w, l),
    }
}

/// Dwie współrzędne w jednej liczbie; ujemne (drugi monitor po lewej) też muszą się zgadzać.
fn pack(x: i32, y: i32) -> isize {
    ((x as u16 as u32) | ((y as u16 as u32) << 16)) as i32 as isize
}

fn ask_all() {
    unsafe {
        let m = RegisterWindowMessageW(w!("TaskbarCreated"));
        // Po tej wiadomości programy zgłaszają swoje ikony jeszcze raz.
        let _ = SendNotifyMessageW(HWND_BROADCAST, m, WPARAM(0), LPARAM(0));
    }
}

/// Inne programy pytają pierwsze okno tej klasy o położenie paska i o okno z przyciskami
/// (bez niego nie działa m.in. pasek postępu na ikonach), więc mamy mówić to samo co prawdziwe.
unsafe fn mirror(own: HWND, real: HWND) {
    if real.is_invalid() {
        return;
    }
    let (mut a, mut b) = (RECT::default(), RECT::default());
    if GetWindowRect(real, &mut a).is_ok() && GetWindowRect(own, &mut b).is_ok() && a != b {
        let _ = SetWindowPos(own, None, a.left, a.top, a.right - a.left, a.bottom - a.top, SWP_NOZORDER | SWP_NOACTIVATE);
    }
    let name = w!("TaskbandHWND");
    let v = GetPropW(real, name);
    if v != GetPropW(own, name) && !v.is_invalid() {
        let _ = SetPropW(own, name, v);
    }
    if IsWindowVisible(own).as_bool() {
        let _ = ShowWindow(own, SW_HIDE);
    }
}

fn keep_first(own: HWND) {
    unsafe {
        let first = FindWindowW(w!("Shell_TrayWnd"), None).unwrap_or_default();
        if first != own {
            let _ = SetWindowPos(own, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
        }
        let bar = find_real(own);
        mirror(own, bar);
        let real = bar.0 as isize;
        if real != REAL.swap(real, Relaxed) && real != 0 {
            // Eksplorator wstał od nowa, a część ikon mogła trafić prosto do niego.
            ask_all();
        }
        let mut all = ICONS.lock().unwrap();
        let n = all.len();
        // Program zamknięty na siłę nie odwołuje swojej ikony.
        all.retain(|i| IsWindow(apps::hw(i.id.hwnd)).as_bool());
        let gone = all.len() != n;
        drop(all);
        if gone && OPEN.load(Relaxed) {
            post(M_TRAY, 0, 0);
        }
    }
}

pub fn start() {
    let _ = std::thread::Builder::new().stack_size(512 * 1024).spawn(|| unsafe {
        com_init(true);
        let Ok(inst) = GetModuleHandleW(None) else { return };
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(host),
            hInstance: inst.into(),
            lpszClassName: w!("Shell_TrayWnd"),
            ..Default::default()
        });
        let old = find_real(HWND::default());
        let mut r = RECT::default();
        // Programy pytają o położenie paska, żeby ustawić przy nim swoje okienka.
        let _ = GetWindowRect(old, &mut r);
        let ex = WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
        let (w, h) = (r.right - r.left, r.bottom - r.top);
        let own = CreateWindowExW(ex, w!("Shell_TrayWnd"), TITLE, WS_POPUP, r.left, r.top, w, h, None, None, inst, None);
        let Ok(own) = own else { return };
        // Programy o niższych uprawnieniach też mają móc zgłosić ikonę.
        let _ = ChangeWindowMessageFilterEx(own, WM_COPYDATA, MSGFLT_ALLOW, None);
        REAL.store(old.0 as isize, Relaxed);
        keep_first(own);
        ask_all();
        SetTimer(own, 1, 700, None);
        SetTimer(own, 2, 3000, None);
        let mut m = MSG::default();
        while GetMessageW(&mut m, None, 0, 0).0 > 0 {
            DispatchMessageW(&m);
        }
    });
}

// ---------- Kliknięcia ----------

#[derive(Clone, Copy, PartialEq)]
enum Press {
    Left,
    Double,
    Right,
}

/// Czy od ostatniego pytania wciśnięto któryś przycisk myszy.
fn pressed() -> bool {
    let any = [VK_LBUTTON, VK_RBUTTON, VK_MBUTTON].map(|k| unsafe { GetAsyncKeyState(k.0 as i32) } != 0);
    any.contains(&true)
}

/// Menu rysowane przez program: małe okno bez ramki, wyrastające z miejsca kliknięcia.
fn like_menu(h: HWND, at: POINT) -> bool {
    let mut a = RECT::default();
    unsafe {
        if h.is_invalid() || !IsWindowVisible(h).as_bool() || GetWindowRect(h, &mut a).is_err() {
            return false;
        }
        let (w, t) = (a.right - a.left, a.bottom - a.top);
        let near = at.x >= a.left - 16 && at.x <= a.right + 16 && at.y >= a.top - 16 && at.y <= a.bottom + 16;
        let frame = GetWindowLongW(h, GWL_STYLE) as u32 & WS_CAPTION.0 == WS_CAPTION.0;
        near && !frame && (8..700).contains(&w) && (8..1000).contains(&t)
    }
}

fn menu_open(at: POINT) -> bool {
    unsafe {
        let mut prev = HWND::default();
        // Zwykłe menu Windows
        while let Ok(h) = FindWindowExW(None, prev, w!("#32768"), None) {
            if h.is_invalid() {
                break;
            }
            if IsWindowVisible(h).as_bool() {
                return true;
            }
            prev = h;
        }
        let f = GetForegroundWindow();
        let mut pid = 0;
        GetWindowThreadProcessId(f, Some(&mut pid));
        pid != std::process::id() && like_menu(f, at)
    }
}

fn own_menu(id: Id, name: String) -> Option<Act> {
    let i = ICONS.lock().unwrap().iter().find(|i| i.id == id).cloned()?;
    let system = i.exe.to_lowercase().contains("\\windows\\");
    let (open, note) = if id.guid == DEFENDER {
        ("windowsdefender:".to_string(), "")
    } else if i.callback != 0 {
        (String::new(), "Ten program działa jako administrator")
    } else {
        (if system { String::new() } else { i.exe }, "Pełne menu po ponownym uruchomieniu programu")
    };
    Some(Act::Menu(Own { name, open, note }))
}

/// Zwraca false, gdy nie wiemy, jak przekazać kliknięcie, i nie ma czego otworzyć.
fn send(id: Id, what: Press, spot: RECT) -> bool {
    let Some(i) = ICONS.lock().unwrap().iter().find(|i| i.id == id).cloned() else { return true };
    if i.callback == 0 {
        if what == Press::Right {
            return false;
        }
        if id.guid == DEFENDER {
            apps::run("windowsdefender:", "open", "");
            return true;
        }
        // Ponowne uruchomienie działającego programu zwykle pokazuje jego okno. Usług systemowych to nie dotyczy.
        if i.exe.is_empty() || i.exe.to_lowercase().contains("\\windows\\") {
            return false;
        }
        if what == Press::Left {
            apps::run(&i.exe, "open", "");
        }
        return true;
    }
    *SPOT.lock().unwrap() = Some((id, spot, Instant::now()));
    let c = cursor();
    // Programy uruchomione jako administrator nie przyjmą od nas kliknięcia.
    let mut ok = true;
    let mut to = |m: u32| unsafe {
        let (w, l) = if i.version >= 4 {
            (pack(c.x, c.y) as u32 as usize, pack(m as i32, i.id.uid as i32))
        } else {
            (i.id.uid as usize, m as isize)
        };
        ok &= PostMessageW(apps::hw(i.id.hwnd), i.callback, WPARAM(w), LPARAM(l)).is_ok();
    };
    unsafe {
        // Teraz my jesteśmy aktywni, więc tylko my możemy pozwolić programowi wyjść na wierzch.
        let _ = AllowSetForegroundWindow(i.pid);
    }
    match what {
        Press::Left => {
            to(WM_LBUTTONDOWN);
            to(WM_LBUTTONUP);
            // Dokumentacja mówi o wersji 4, ale Eksplorator robi to już od trzeciej.
            if i.version >= 3 {
                to(WM_USER); // NIN_SELECT
            }
        }
        Press::Double => {
            to(WM_LBUTTONDBLCLK);
            to(WM_LBUTTONUP);
        }
        Press::Right => {
            to(WM_RBUTTONDOWN);
            to(WM_RBUTTONUP);
            if i.version >= 3 {
                to(WM_CONTEXTMENU);
            }
        }
    }
    ok
}

// ---------- Okno ----------

/// Nazwa dla człowieka. Część programów przedstawia się w opisie pliku jako „Container"
/// albo „Services" – wtedy lepsza jest pierwsza część podpowiedzi.
fn label(desc: &str, tip: &str) -> String {
    let first = tip.lines().next().unwrap_or("").split([':', '|']).next().unwrap_or("");
    let first = first.split(" - ").next().unwrap_or("").split(" – ").next().unwrap_or("").trim();
    let low = desc.to_lowercase();
    // Ikony samego Eksploratora (odłączanie urządzeń, mikrofon) opisuje tylko podpowiedź.
    if low.contains("explorer") && !first.is_empty() {
        return first.to_string();
    }
    let vague = desc.is_empty()
        || ["container", "services", "service", "tray", "notification", "click-to-run", "helper", "host"]
            .iter()
            .any(|w| low.contains(w));
    if vague && (2..=32).contains(&first.chars().count()) {
        first.to_string()
    } else if desc.is_empty() {
        "Bez nazwy".into()
    } else {
        // „qBittorrent - A Bittorrent Client" → „qBittorrent"
        desc.split(" - ").next().unwrap_or(desc).trim().to_string()
    }
}

/// Dzieli nazwę na najwyżej dwa wiersze mieszczące się w `w`.
fn two_lines<'a>(g: &Gfx, s: &'a str, f: Font, w: f32) -> (&'a str, &'a str) {
    if g.width(s, f) <= w {
        return (s, "");
    }
    let cut = s.match_indices(' ').map(|x| x.0).filter(|i| g.width(&s[..*i], f) <= w).last();
    cut.map_or((s, ""), |i| (&s[..i], &s[i + 1..]))
}

pub const W: f32 = 368.0;
const PAD: f32 = 14.0;
const COLS: usize = 4;
const CW: f32 = (W - 2.0 * PAD) / COLS as f32;
const CH: f32 = 80.0;
const TOP: f32 = 46.0;
const FOOT: f32 = 114.0;

struct Cell {
    id: Id,
    name: String,
    tip: String,
    img: Option<Img>,
    exe: String,
    /// Wiemy, jak przekazać kliknięcia; bez tego działa tylko otwieranie programu.
    full: bool,
}

pub enum Act {
    OldBar,
    /// Nie umiemy pokazać menu programu, więc pokazujemy własne.
    Menu(Own),
}

/// Zastępcze menu ikony.
pub struct Own {
    pub name: String,
    /// Co uruchomić po wybraniu „Otwórz"; puste, gdy nie ma czego.
    pub open: String,
    pub note: &'static str,
}

/// Panel stracił aktywność na rzecz menu programu, ale ma zostać na ekranie.
struct Loose {
    /// Gdzie kliknięto: tam program otwiera menu.
    at: POINT,
    /// Program aktywny przed otwarciem panelu. Jego powrót po zamknięciu menu to nic nowego.
    base: isize,
    /// Czy przy poprzednim sprawdzeniu było otwarte menu.
    menu: bool,
}

pub struct View {
    cells: Vec<Cell>,
    /// Pierwszy widoczny wiersz, gdy nie wszystkie się mieszczą.
    row: usize,
    rows: usize,
    last: Option<(Id, Instant)>,
    base: isize,
    right_at: Option<Instant>,
    loose: Option<Loose>,
}

impl Drop for View {
    fn drop(&mut self) {
        OPEN.store(false, Relaxed);
    }
}

impl View {
    pub fn new(base: isize) -> View {
        OPEN.store(true, Relaxed);
        // Co jakiś czas sprawdź, czy ktoś nie pojawił się poza naszą wiedzą.
        discover();
        let mut v = View { cells: vec![], row: 0, rows: 1, last: None, base, right_at: None, loose: None };
        v.sync();
        v
    }

    pub fn sync(&mut self) {
        // Nowy panel mógł powstać, zanim zniknął poprzedni i zgasił znacznik.
        OPEN.store(true, Relaxed);
        let all = ICONS.lock().unwrap();
        self.cells = all
            .iter()
            .filter(|i| !i.hidden)
            .map(|i| Cell {
                id: i.id,
                name: if i.id.guid == DEFENDER { "Ochrona Windows".into() } else { label(i.desc.as_deref().unwrap_or(""), &i.tip) },
                tip: i.tip.clone(),
                img: i.img.clone(),
                exe: i.exe.clone(),
                full: i.callback != 0,
            })
            .collect();
        drop(all);
        self.cells.sort_by_cached_key(|c| (search::fold(&c.name), c.id.hwnd, c.id.uid));
    }

    /// Dopasowuje liczbę wierszy do ekranu i zwraca wysokość okna.
    pub fn height(&mut self, room: f32) -> f32 {
        let all = self.cells.len().div_ceil(COLS).max(1);
        self.rows = all.min(((room - TOP - FOOT) / CH) as usize).max(1);
        self.row = self.row.min(all - self.rows);
        TOP + self.rows as f32 * CH + FOOT
    }

    pub fn wheel(&mut self, up: bool) {
        let most = self.cells.len().div_ceil(COLS).max(1).saturating_sub(self.rows);
        self.row = if up { self.row.saturating_sub(1) } else { (self.row + 1).min(most) };
    }

    fn shown(&self) -> impl Iterator<Item = (R, &Cell)> {
        self.cells.iter().skip(self.row * COLS).take(self.rows * COLS).enumerate().map(|(k, c)| {
            (r(PAD + (k % COLS) as f32 * CW, TOP + (k / COLS) as f32 * CH, CW, CH), c)
        })
    }

    fn old_bar(&self) -> R {
        r(PAD, TOP + self.rows as f32 * CH + 62.0, W - 2.0 * PAD, 36.0)
    }

    pub fn click(&mut self, p: &Popup, x: f32, y: f32, right: bool) -> Option<Act> {
        if self.old_bar().has(x, y) {
            return (!right).then_some(Act::OldBar);
        }
        let (a, id) = self.shown().find(|(a, _)| a.has(x, y)).map(|(a, c)| (a, c.id))?;
        let limit = std::time::Duration::from_millis(unsafe { GetDoubleClickTime() } as u64);
        let twice = self.last.take().is_some_and(|(i, t)| i == id && t.elapsed() < limit);
        let what = match (right, twice) {
            (true, _) => Press::Right,
            (_, true) => Press::Double,
            _ => Press::Left,
        };
        if what == Press::Left {
            self.last = Some((id, Instant::now()));
        }
        if right {
            self.right_at = Some(Instant::now());
            // Kolejne menu otwarte, gdy panel jest już nieaktywny, ma swoje własne miejsce.
            if let Some(l) = &mut self.loose {
                (l.at, l.menu) = (cursor(), true);
            }
        }
        if send(id, what, p.on_screen(a)) {
            return None;
        }
        self.right_at = Some(Instant::now());
        own_menu(id, self.shown().find(|(_, c)| c.id == id).map(|(_, c)| c.name.clone()).unwrap_or_default())
    }

    /// Panel znowu jest aktywny i zamyka się po staremu.
    pub fn settle(&mut self) {
        (self.loose, self.right_at) = (None, None);
    }

    /// Panel przestał być aktywny. Zwraca true, jeśli ma mimo to zostać, bo właśnie otwiera się menu.
    pub fn loosen(&mut self) -> bool {
        if self.loose.is_none() && self.right_at.is_some_and(|t| t.elapsed().as_millis() < 2000) {
            pressed(); // sam prawy klik już się liczył
            self.loose = Some(Loose { at: cursor(), base: self.base, menu: true });
        }
        self.loose.is_some()
    }

    /// Sprawdza co chwilę nieaktywny panel. Zwraca true, gdy pora go zamknąć.
    pub fn done(&mut self) -> Option<bool> {
        let l = self.loose.as_mut()?;
        let was = std::mem::replace(&mut l.menu, menu_open(l.at));
        let f = unsafe { GetAncestor(GetForegroundWindow(), GA_ROOT) };
        // Wybrano coś, co otworzyło okno programu.
        if apps::is_app_window(f) && f.0 as isize != l.base && !like_menu(f, l.at) {
            return Some(true);
        }
        // Klik przy otwartym menu należy do menu: wybiera z niego albo je zamyka.
        if !pressed() || was || l.menu {
            return Some(false);
        }
        let under = unsafe { GetAncestor(WindowFromPoint(cursor()), GA_ROOT) };
        let mut pid = 0;
        unsafe { GetWindowThreadProcessId(under, Some(&mut pid)) };
        Some(pid != std::process::id())
    }

    /// Co jest pod kursorem – żeby odrysowywać tylko przy zmianie.
    pub fn hot(&self, m: Option<(f32, f32)>) -> usize {
        let Some((x, y)) = m else { return 0 };
        if self.old_bar().has(x, y) {
            return 1;
        }
        self.shown().position(|(a, _)| a.has(x, y)).map_or(0, |k| k + 2)
    }

    pub fn draw(&self, p: &Popup, g: &Gfx, icons: &images::Icons) {
        p.begin();
        let s = &p.surf;
        s.text(g, "Działają w tle", r(PAD + 6.0, 10.0, 240.0, 28.0), font(15.0, 600), WHITE);
        let n = self.cells.len().to_string();
        s.text(g, &n, r(W - PAD - 66.0, 10.0, 60.0, 28.0), font(12.5, 600).al(Al::Right), DIM);

        let mut hot = None;
        for (a, c) in self.shown() {
            let b = a.inset(3.0);
            if p.mouse.is_some_and(|(x, y)| a.has(x, y)) {
                s.rrect(b, 13.0, HOVER);
                hot = Some(c);
            } else {
                s.rrect(b, 13.0, [1.0, 1.0, 1.0, 0.04]);
            }
            let i = r(a.x + a.w / 2.0 - 13.0, a.y + 12.0, 26.0, 26.0);
            let own = if c.img.is_none() && !c.exe.is_empty() { icons.get(&c.exe, 32) } else { None };
            match c.img.as_ref().or(own.as_ref()) {
                Some(m) => s.img(m, i, 1.0),
                None => s.text(g, "\u{ECAA}", i, glyph(20.0), DIM),
            }
            let f = font(11.0, 500);
            let (one, two) = two_lines(g, &c.name, f, b.w - 8.0);
            let y = a.y + if two.is_empty() { 48.0 } else { 42.0 };
            s.text(g, one, r(b.x + 3.0, y, b.w - 6.0, 16.0), f.al(Al::Center), WHITE);
            s.text(g, two, r(b.x + 3.0, y + 14.0, b.w - 6.0, 16.0), f.al(Al::Center), WHITE);
        }
        let y = TOP + self.rows as f32 * CH;
        if self.cells.is_empty() {
            let all = r(0.0, TOP, W, CH);
            s.text(g, "Nic nie działa w tle", all, font(13.0, 500).al(Al::Center), DIM);
        }

        // Opis ikony pod kursorem
        let card = r(PAD + 3.0, y + 6.0, W - 2.0 * PAD - 6.0, 48.0);
        s.rrect(card, 12.0, [1.0, 1.0, 1.0, 0.05]);
        let more = self.cells.len() > self.rows * COLS;
        let (head, sub) = match hot {
            Some(c) if !c.full => (c.name.clone(), "Menu wróci po ponownym uruchomieniu programu".to_string()),
            Some(c) => (c.name.clone(), c.tip.lines().filter(|l| *l != c.name).collect::<Vec<_>>().join(", ")),
            None => (
                "Klik otwiera, prawy przycisk pokazuje menu".to_string(),
                if more { "Kółko myszy przewija listę" } else { "Najedź na ikonę, aby zobaczyć szczegóły" }.to_string(),
            ),
        };
        let (tx, tw) = (card.x + 12.0, card.w - 24.0);
        if sub.is_empty() {
            s.text(g, &head, r(tx, card.y, tw, card.h), font(12.5, 600), WHITE);
        } else {
            s.text(g, &head, r(tx, card.y + 5.0, tw, 20.0), font(12.5, 600), WHITE);
            s.text(g, &sub, r(tx, card.y + 24.0, tw, 18.0), font(11.5, 400), DIM);
        }

        let b = self.old_bar();
        let b = r(b.x + 3.0, b.y, b.w - 6.0, b.h);
        s.rrect(b, 10.0, if p.mouse.is_some_and(|(x, y)| b.has(x, y)) { HOVER } else { FILL });
        s.text(g, "\u{E90E}", r(b.x + 8.0, b.y, 24.0, b.h), glyph(13.0), DIM);
        s.text(g, "Pokaż stary pasek Windows", r(b.x + 38.0, b.y, b.w - 44.0, b.h), font(12.5, 500), WHITE);
        p.end();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uklad_danych_jak_w_shell32() {
        assert_eq!(std::mem::size_of::<Nid>(), 956);
        assert_eq!(std::mem::size_of::<Notify>(), 964);
        assert_eq!(std::mem::size_of::<Where>(), 40);
    }

    #[test]
    fn nazwy() {
        assert_eq!(label("NVIDIA Container", "NVIDIA Settings"), "NVIDIA Settings");
        assert_eq!(label("RiotClientServices", "Riot Client"), "Riot Client");
        assert_eq!(label("LGHUB System Tray", "G HUB"), "G HUB");
        assert_eq!(label("Steam", "Steam - synchronizing"), "Steam");
        assert_eq!(label("Discord", ""), "Discord");
        assert_eq!(label("", ""), "Bez nazwy");
        assert_eq!(label("qBittorrent - A Bittorrent Client", "qBittorrent v5\nDL: 1"), "qBittorrent");
        let usb = "Safely Remove Hardware and Eject Media";
        assert_eq!(label("Windows Explorer", usb), usb);
    }

    #[test]
    fn wspolrzedne_drugiego_monitora() {
        let l = pack(-1087, 293);
        assert_eq!((l as i16 as i32, (l >> 16) as i16 as i32), (-1087, 293));
        assert_eq!(pack(WM_CONTEXTMENU as i32, 7) as u32, 0x0007_007B);
    }

    #[test]
    fn tozsamosc_ikon() {
        let a = Id { hwnd: 1, uid: 2, guid: [0; 16] };
        assert!(a.same(&Id { hwnd: 1, uid: 2, guid: [0; 16] }));
        assert!(!a.same(&Id { hwnd: 1, uid: 3, guid: [0; 16] }));
        let g = Id { hwnd: 5, uid: 0, guid: [7; 16] };
        assert!(g.same(&Id { hwnd: 9, uid: 1, guid: [7; 16] }) && !g.same(&a));
    }
}
