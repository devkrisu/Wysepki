//! Wyszukiwarka pod klawiszem Win: aplikacje, pliki, ustawienia, rachunki i internet.

use crate::gfx::*;
use crate::switcher::hint_key;
use crate::*;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::Mutex;
use windows::core::*;
use windows::Win32::System::Com::*;
use windows::Win32::UI::Shell::*;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    App,
    File,
    Folder,
    Setting,
    Calc,
    Cmd,
    Web,
}

#[derive(Clone)]
pub struct Item {
    pub name: String,
    pub kind: Kind,
    pub id: String,
    score: i32,
}

/// (nazwa, identyfikator w shell:AppsFolder)
pub static APPS: Mutex<Vec<(String, String)>> = Mutex::new(vec![]);
/// Pliki trzymamy tylko, gdy okno jest otwarte.
static FILES: Mutex<Vec<(PathBuf, bool)>> = Mutex::new(vec![]);
static GENERATION: AtomicU32 = AtomicU32::new(0);

const SETTINGS: &[(&str, &str)] = &[
    ("Ekran", "display"),
    ("Dźwięk", "sound"),
    ("Powiadomienia", "notifications"),
    ("Zasilanie i uśpienie", "powersleep"),
    ("Pamięć i miejsce na dysku", "storagesense"),
    ("Bluetooth i urządzenia", "bluetooth"),
    ("Drukarki", "printers"),
    ("Mysz", "mousetouchpad"),
    ("Sieć i internet", "network"),
    ("Wi-Fi", "network-wifi"),
    ("VPN", "network-vpn"),
    ("Tapeta i tło pulpitu", "personalization-background"),
    ("Kolory i tryb ciemny", "colors"),
    ("Ekran blokady", "lockscreen"),
    ("Pasek zadań", "taskbar"),
    ("Zainstalowane aplikacje", "appsfeatures"),
    ("Aplikacje domyślne", "defaultapps"),
    ("Aplikacje autostartu", "startupapps"),
    ("Konta użytkowników", "accounts"),
    ("Data i godzina", "dateandtime"),
    ("Język i klawiatura", "regionlanguage"),
    ("Tryb gry", "gaming-gamemode"),
    ("Mikrofon – prywatność", "privacy-microphone"),
    ("Kamera – prywatność", "privacy-webcam"),
    ("Windows Update", "windowsupdate"),
    ("Informacje o komputerze", "about"),
];

const COMMANDS: &[(&str, &str)] =
    &[("Zablokuj komputer", "lock"), ("Aplikacje w tle", "background"), ("Pokaż zwykły pasek Windows", "tray"), ("Zamknij Wysepki", "quit")];

/// Małe litery bez polskich ogonków.
pub fn fold(s: &str) -> String {
    s.chars()
        .flat_map(|c| c.to_lowercase())
        .map(|c| match c {
            'ą' => 'a',
            'ć' => 'c',
            'ę' => 'e',
            'ł' => 'l',
            'ń' => 'n',
            'ó' => 'o',
            'ś' => 's',
            'ź' | 'ż' => 'z',
            c => c,
        })
        .collect()
}

/// Im więcej, tym lepsze dopasowanie. Oba argumenty już po `fold`.
fn score(name: &str, q: &str) -> Option<i32> {
    if name == q {
        return Some(1000);
    }
    if name.starts_with(q) {
        return Some(800 - (name.len() as i32).min(100));
    }
    if let Some(i) = name.find(q) {
        let word = name[..i].chars().last().is_some_and(|c| !c.is_alphanumeric());
        return Some(if word { 650 } else { 400 } - (name.len() as i32).min(100));
    }
    if q.contains(' ') {
        return q.split(' ').all(|w| name.contains(w)).then_some(350);
    }
    // Inicjały: „vsc" → Visual Studio Code
    let ini: String = name.split(|c: char| !c.is_alphanumeric()).filter_map(|w| w.chars().next()).collect();
    (q.len() > 1 && ini.starts_with(q)).then_some(500)
}

// ---------- Kalkulator ----------

struct Calc<'a> {
    s: &'a [u8],
    i: usize,
}

impl Calc<'_> {
    fn peek(&self) -> u8 {
        self.s.get(self.i).copied().unwrap_or(0)
    }
    fn sum(&mut self) -> Option<f64> {
        let mut a = self.product()?;
        loop {
            match self.peek() {
                b'+' => {
                    self.i += 1;
                    a += self.product()?;
                }
                b'-' => {
                    self.i += 1;
                    a -= self.product()?;
                }
                _ => return Some(a),
            }
        }
    }
    fn product(&mut self) -> Option<f64> {
        let mut a = self.power()?;
        loop {
            match self.peek() {
                b'*' => {
                    self.i += 1;
                    a *= self.power()?;
                }
                b'/' => {
                    self.i += 1;
                    a /= self.power()?;
                }
                _ => return Some(a),
            }
        }
    }
    fn power(&mut self) -> Option<f64> {
        let a = self.atom()?;
        if self.peek() == b'^' {
            self.i += 1;
            return Some(a.powf(self.power()?));
        }
        Some(a)
    }
    fn atom(&mut self) -> Option<f64> {
        let v = match self.peek() {
            b'-' => {
                self.i += 1;
                return Some(-self.power()?);
            }
            b'(' => {
                self.i += 1;
                let v = self.sum()?;
                if self.peek() != b')' {
                    return None;
                }
                self.i += 1;
                v
            }
            _ => {
                let st = self.i;
                while self.peek().is_ascii_digit() || self.peek() == b'.' {
                    self.i += 1;
                }
                std::str::from_utf8(&self.s[st..self.i]).ok()?.parse().ok()?
            }
        };
        if self.peek() == b'%' {
            self.i += 1;
            return Some(v / 100.0);
        }
        Some(v)
    }
}

/// „18% z 240", „2+2*2", „(3,5+1)^2"
pub fn calc(q: &str) -> Option<String> {
    let t = q.to_lowercase().replace(" of ", "*").replace(" z ", "*").replace(',', ".").replace(['×', 'x'], "*");
    let t: String = t.replace(['÷', ':'], "/").chars().filter(|c| !c.is_whitespace()).collect();
    let has_digit = t.bytes().any(|c| c.is_ascii_digit());
    if !has_digit || !t.bytes().skip(1).any(|c| b"+-*/^%".contains(&c)) {
        return None;
    }
    let mut c = Calc { s: t.as_bytes(), i: 0 };
    let v = c.sum()?;
    if c.i != t.len() || !v.is_finite() {
        return None;
    }
    let s = format!("{v:.8}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    Some(if s == "-0" { "0".into() } else { s.replace('.', ",") })
}

// ---------- Indeks ----------

fn pw(p: PWSTR) -> String {
    unsafe {
        let s = p.to_string().unwrap_or_default();
        CoTaskMemFree(Some(p.0 as _));
        s
    }
}

fn load_apps() -> Result<Vec<(String, String)>> {
    unsafe {
        let f: IShellItem = SHCreateItemFromParsingName(w!("shell:AppsFolder"), None)?;
        let en: IEnumShellItems = f.BindToHandler(None, &BHID_EnumItems)?;
        let mut out = vec![];
        loop {
            let mut it = [None];
            let mut n = 0;
            if en.Next(&mut it, Some(&mut n)).is_err() || n == 0 {
                break;
            }
            let Some(i) = it[0].take() else { break };
            let (Ok(name), Ok(id)) = (i.GetDisplayName(SIGDN_NORMALDISPLAY), i.GetDisplayName(SIGDN_PARENTRELATIVEPARSING))
            else {
                continue;
            };
            let (name, id) = (pw(name), pw(id));
            let low = fold(&name);
            if id.starts_with("http") || low.contains("uninstall") || low.contains("odinstaluj") {
                continue;
            }
            out.push((name, id));
        }
        Ok(out)
    }
}

/// Kiedy ostatnio czytaliśmy listę aplikacji (0 = nigdy albo się nie udało).
static APPS_AT: AtomicU64 = AtomicU64::new(0);

/// Odświeża listę aplikacji, jeśli ma ponad 2 minuty – nowo zainstalowane mają się znaleźć same.
pub fn index_apps() {
    let now = unsafe { GetTickCount64() };
    let last = APPS_AT.load(Relaxed);
    if last != 0 && now - last < 120_000 {
        return;
    }
    APPS_AT.store(now, Relaxed);
    std::thread::spawn(|| {
        com_init(true);
        match load_apps() {
            Ok(v) if !v.is_empty() => {
                let mut a = APPS.lock().unwrap();
                if *a != v {
                    *a = v;
                    drop(a);
                    post(M_INDEX, 0, 0);
                }
            }
            _ => APPS_AT.store(0, Relaxed),
        }
    });
}

fn walk(dir: &Path, depth: u32, gen: u32, left: &mut usize) {
    let mut found = vec![];
    let mut dirs = vec![];
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = e.file_name();
        let n = name.to_string_lossy();
        if n.starts_with('.') || n.starts_with('~') || n == "desktop.ini" || *left == 0 {
            continue;
        }
        let Ok(t) = e.file_type() else { continue };
        *left -= 1;
        if t.is_dir() && depth > 0 && !matches!(&*n, "node_modules" | "target" | "__pycache__" | "venv") {
            dirs.push(e.path());
        }
        found.push((e.path(), t.is_dir()));
    }
    {
        let mut f = FILES.lock().unwrap();
        if GENERATION.load(Relaxed) != gen {
            return; // okno już zamknięte
        }
        f.extend(found);
    }
    for d in dirs {
        walk(&d, depth - 1, gen, left);
    }
}

fn index_files() {
    let gen = GENERATION.fetch_add(1, Relaxed) + 1;
    std::thread::spawn(move || {
        com_init(true);
        let mut left = 20_000;
        for id in [
            FOLDERID_Desktop,
            FOLDERID_Downloads,
            FOLDERID_Documents,
            FOLDERID_Pictures,
            FOLDERID_Videos,
            FOLDERID_Music,
        ] {
            if let Ok(p) = unsafe { SHGetKnownFolderPath(&id, KF_FLAG_DEFAULT, None) } {
                walk(Path::new(&pw(p)), 3, gen, &mut left);
            }
        }
        post(M_INDEX, 0, 0);
    });
}

// ---------- Okno ----------

pub const W: f32 = 760.0;
pub const HT: f32 = 456.0;
const TOP: f32 = 58.0;
const ROW: f32 = 46.0;
const LEFT: f32 = 470.0;
const ROWS: usize = 7;

pub struct Search {
    pub popup: Popup,
    pub q: String,
    all_selected: bool,
    items: Vec<Item>,
    pub sel: usize,
    /// Użytkownik sam wybrał wiersz, więc ma zostać zaznaczony, gdy lista się uzupełni.
    chosen: bool,
}

/// Co ma się stać po wybraniu.
pub enum Do {
    Open(Item),
    Admin(Item),
    Location(Item),
}

impl Drop for Search {
    fn drop(&mut self) {
        GENERATION.fetch_add(1, Relaxed);
        *FILES.lock().unwrap() = vec![];
    }
}

impl Search {
    pub fn new(g: &Gfx, bar: &Bar, uses: &HashMap<String, u32>) -> Result<Search> {
        let (mw, _) = bar.size();
        let popup = Popup::new(g, bar, K_SEARCH, (mw - W) / 2.0, W, HT, true)?;
        index_files();
        index_apps();
        let mut s = Search { popup, q: String::new(), all_selected: false, items: vec![], sel: 0, chosen: false };
        s.update(uses);
        Ok(s)
    }

    pub fn update(&mut self, uses: &HashMap<String, u32>) {
        let q = fold(self.q.trim());
        let mut v: Vec<Item> = vec![];
        let mut add = |name: &str, kind: Kind, id: &str, score: i32| {
            v.push(Item { name: name.into(), kind, id: id.into(), score });
        };
        let bonus = |id: &str| uses.get(id).map(|n| (*n as i32 * 12).min(180)).unwrap_or(0);
        for (n, id) in APPS.lock().unwrap().iter() {
            if q.is_empty() {
                let u = bonus(id);
                if u > 0 {
                    add(n, Kind::App, id, u);
                }
            } else if let Some(s) = score(&fold(n), &q) {
                add(n, Kind::App, id, s + 120 + bonus(id));
            }
        }
        if !q.is_empty() {
            for (n, id) in SETTINGS {
                if let Some(s) = score(&fold(n), &q) {
                    add(n, Kind::Setting, id, s);
                }
            }
            for (n, id) in COMMANDS {
                if let Some(s) = score(&fold(n), &q) {
                    add(n, Kind::Cmd, id, s - 50);
                }
            }
            if q.len() > 1 {
                for (p, dir) in FILES.lock().unwrap().iter() {
                    let n = p.file_name().unwrap_or_default().to_string_lossy();
                    if let Some(s) = score(&fold(&n), &q) {
                        let id = p.to_string_lossy();
                        let n = n.strip_suffix(".lnk").unwrap_or(&n);
                        add(n, if *dir { Kind::Folder } else { Kind::File }, &id, s + bonus(&id));
                    }
                }
            }
            if let Some(a) = calc(&self.q) {
                add(&a, Kind::Calc, &a, 5000);
            }
            add(&format!("Szukaj w internecie „{}”", self.q.trim()), Kind::Web, self.q.trim(), -1000);
        }
        v.sort_by(|a, b| b.score.cmp(&a.score).then_with(|| a.name.len().cmp(&b.name.len())));
        if q.is_empty() && v.is_empty() {
            for (n, id) in APPS.lock().unwrap().iter().take(ROWS) {
                v.push(Item { name: n.clone(), kind: Kind::App, id: id.clone(), score: 0 });
            }
        }
        // Wyszukiwanie w sieci zostaje widoczne zawsze jako ostatnie.
        if v.len() > ROWS {
            let web = v.pop().filter(|i| i.kind == Kind::Web);
            v.truncate(if web.is_some() { ROWS - 1 } else { ROWS });
            v.extend(web);
        }
        let keep = if self.chosen { self.current().map(|i| (i.kind, i.id.clone())) } else { None };
        self.items = v;
        if let Some(n) = keep.and_then(|k| self.items.iter().position(|i| (i.kind, i.id.clone()) == k)) {
            self.sel = n;
        }
        self.sel = self.sel.min(self.items.len().saturating_sub(1));
    }

    pub fn current(&self) -> Option<&Item> {
        self.items.get(self.sel)
    }

    pub fn char(&mut self, c: char) {
        match c {
            '\u{8}' => {
                if self.all_selected {
                    self.q.clear();
                } else {
                    self.q.pop();
                }
            }
            '\u{7f}' => {
                // Ctrl+Backspace: usuń ostatnie słowo
                let t = self.q.trim_end();
                let cut = t.rfind(' ').map(|i| i + 1).unwrap_or(0);
                self.q.truncate(cut);
            }
            '\u{1}' => {
                self.all_selected = !self.q.is_empty();
                return;
            }
            '\u{16}' => {
                if let Some(t) = clipboard_get() {
                    if self.all_selected {
                        self.q.clear();
                    }
                    self.q.push_str(t.lines().next().unwrap_or("").trim());
                    let n = self.q.char_indices().nth(120).map(|x| x.0);
                    if let Some(n) = n {
                        self.q.truncate(n);
                    }
                }
            }
            c if c >= ' ' => {
                if self.all_selected {
                    self.q.clear();
                }
                if self.q.len() < 120 {
                    self.q.push(c);
                }
            }
            _ => return,
        }
        self.all_selected = false;
        self.chosen = false;
        self.sel = 0;
    }

    pub fn step(&mut self, d: isize) {
        let n = self.items.len() as isize;
        if n > 0 {
            self.sel = (self.sel as isize + d).rem_euclid(n) as usize;
            self.chosen = true;
        }
    }

    fn row(k: usize) -> R {
        r(10.0, TOP + 6.0 + k as f32 * ROW, LEFT - 20.0, ROW - 2.0)
    }

    fn action(k: usize) -> R {
        r(LEFT + 10.0, 214.0 + k as f32 * 38.0, W - LEFT - 30.0, 36.0)
    }

    pub fn hover(&mut self, x: f32, y: f32) -> bool {
        match (0..self.items.len()).find(|k| Self::row(*k).has(x, y)) {
            Some(k) if k != self.sel => {
                self.sel = k;
                self.chosen = true;
                true
            }
            _ => false,
        }
    }

    pub fn click(&self, x: f32, y: f32) -> Option<Do> {
        let it = self.current()?.clone();
        if Self::row(self.sel).has(x, y) || Self::action(0).has(x, y) {
            return Some(Do::Open(it));
        }
        let n = actions(it.kind);
        if n > 1 && Self::action(1).has(x, y) {
            return Some(if it.kind == Kind::App { Do::Admin(it) } else { Do::Location(it) });
        }
        if n > 2 && Self::action(2).has(x, y) {
            return Some(Do::Location(it));
        }
        None
    }

    pub fn draw(&mut self, g: &Gfx, icons: &images::Icons) {
        self.popup.begin();
        let s = &self.popup.surf;
        // Pole wpisywania
        s.text(g, "\u{E721}", r(20.0, 0.0, 22.0, TOP), glyph(16.0), DIM);
        let f = font(18.0, 500);
        let field = r(54.0, 0.0, W - 80.0, TOP);
        if self.q.is_empty() {
            s.text(g, "Szukaj aplikacji, plików, ustawień lub policz coś", field, font(18.0, 400), FAINT);
        } else {
            let w = g.width(&self.q, f).min(field.w - 6.0);
            if self.all_selected {
                s.rrect(r(field.x - 2.0, 16.0, w + 4.0, 26.0), 5.0, [0.33, 0.69, 0.95, 0.40]);
            }
            s.text(g, &self.q, field, f, WHITE);
        }
        let cx = field.x + if self.q.is_empty() { -3.0 } else { g.width(&self.q, f).min(field.w - 6.0) + 1.5 };
        s.rrect(r(cx, 19.0, 1.8, 20.0), 0.9, BLUE);
        s.rrect(r(16.0, TOP, W - 32.0, 1.0), 0.5, [1.0, 1.0, 1.0, 0.09]);

        for (k, it) in self.items.iter().enumerate() {
            let a = Self::row(k);
            if k == self.sel {
                s.rrect(a, 10.0, HOVER);
                s.text(g, "\u{E751}", r(a.right() - 34.0, a.y, 24.0, a.h), glyph(12.0), DIM);
            }
            draw_icon(s, g, icons, it, r(a.x + 11.0, a.y + 9.0, 26.0, 26.0), 32);
            let w = a.w - 90.0;
            s.text(g, &it.name, r(a.x + 48.0, a.y + 4.0, w, 20.0), font(13.5, 600), WHITE);
            s.text(g, &subtitle(it), r(a.x + 48.0, a.y + 22.0, w, 17.0), font(11.5, 400), DIM);
        }

        // Szczegóły po prawej
        let card = r(LEFT, TOP + 12.0, W - LEFT - 14.0, HT - TOP - 60.0);
        s.rrect(card, 14.0, [1.0, 1.0, 1.0, 0.045]);
        if let Some(it) = self.items.get(self.sel) {
            let mid = card.x + card.w / 2.0;
            draw_icon(s, g, icons, it, r(mid - 24.0, card.y + 20.0, 48.0, 48.0), 48);
            let t = r(card.x + 14.0, card.y + 78.0, card.w - 28.0, 24.0);
            s.text(g, &it.name, t, font(16.0, 600).al(Al::Center), WHITE);
            s.text(g, label(it.kind), r(t.x, t.y + 24.0, t.w, 18.0), font(12.0, 400).al(Al::Center), DIM);
            let first = match it.kind {
                Kind::Calc => ("\u{E8C8}", "Skopiuj wynik", "↵"),
                Kind::Web => ("\u{E774}", "Otwórz przeglądarkę", "↵"),
                Kind::Cmd => ("\u{E768}", "Wykonaj", "↵"),
                _ => ("\u{E8A7}", "Otwórz", "↵"),
            };
            let mut list = vec![first];
            match it.kind {
                Kind::App => {
                    list.push(("\u{EA18}", "Uruchom jako administrator", "Ctrl ⇧ ↵"));
                    list.push(("\u{E8B7}", "Pokaż w folderze", "Ctrl O"));
                }
                Kind::File | Kind::Folder => list.push(("\u{E8B7}", "Pokaż w folderze", "Ctrl O")),
                _ => {}
            }
            for (k, (gl, name, key)) in list.into_iter().enumerate() {
                let a = Self::action(k);
                if self.popup.mouse.is_some_and(|(x, y)| a.has(x, y)) {
                    s.rrect(a, 9.0, HOVER);
                }
                s.text(g, gl, r(a.x + 6.0, a.y, 22.0, a.h), glyph(13.0), DIM);
                s.text(g, name, r(a.x + 36.0, a.y, a.w - 40.0, a.h), font(12.5, 500), WHITE);
                if k == 0 {
                    s.text(g, "\u{E751}", r(a.right() - 30.0, a.y, 22.0, a.h), glyph(11.0), DIM);
                } else if a.w - 40.0 > g.width(name, font(12.5, 500)) + g.width(key, font(11.0, 500)) + 12.0 {
                    s.text(g, key, r(a.x, a.y, a.w - 10.0, a.h), font(11.0, 500).al(Al::Right), FAINT);
                }
            }
        } else {
            s.text(g, "Nic nie znaleziono", r(0.0, TOP, LEFT, 200.0), font(14.0, 500).al(Al::Center), DIM);
        }
        let mut x = LEFT - 12.0;
        for (key, what) in [("Esc", "zamknij"), ("Enter", "otwórz"), ("↑↓", "wybór")] {
            x = hint_key(s, g, x, HT - 34.0, key, what);
        }
        self.popup.end();
        self.popup.show();
    }
}

fn actions(k: Kind) -> usize {
    match k {
        Kind::App => 3,
        Kind::File | Kind::Folder => 2,
        _ => 1,
    }
}

fn label(k: Kind) -> &'static str {
    match k {
        Kind::App => "Aplikacja",
        Kind::File => "Plik",
        Kind::Folder => "Folder",
        Kind::Setting => "Ustawienia Windows",
        Kind::Calc => "Kalkulator",
        Kind::Cmd => "Polecenie",
        Kind::Web => "Internet",
    }
}

fn subtitle(i: &Item) -> String {
    match i.kind {
        Kind::File | Kind::Folder => Path::new(&i.id)
            .parent()
            .and_then(|p| p.file_name())
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default(),
        k => label(k).into(),
    }
}

pub fn shell_name(i: &Item) -> String {
    match i.kind {
        Kind::App => format!("shell:AppsFolder\\{}", i.id),
        _ => i.id.clone(),
    }
}

fn draw_icon(s: &Surface, g: &Gfx, icons: &images::Icons, i: &Item, a: R, size: i32) {
    let gl = match i.kind {
        Kind::App | Kind::File | Kind::Folder => {
            match icons.get(&shell_name(i), size) {
                Some(im) => s.img(&im, a, 1.0),
                None => {
                    s.rrect(a, a.w * 0.25, FILL);
                    let gl = if i.kind == Kind::Folder { "\u{E8B7}" } else { "\u{E8A5}" };
                    s.text(g, gl, a, glyph(a.w * 0.5), DIM);
                }
            }
            return;
        }
        Kind::Setting => "\u{E713}",
        Kind::Calc => "\u{E8EF}",
        Kind::Cmd => "\u{E756}",
        Kind::Web => "\u{E774}",
    };
    s.rrect(a, a.w * 0.28, [0.33, 0.69, 0.95, 0.20]);
    s.text(g, gl, a, glyph(a.w * 0.52), ICE);
}
