//! Zużycie AI. Liczymy wyłącznie z plików, które Claude Code i Codex same zapisują na dysku.
//! Program nie czyta tokenów logowania i nic nigdzie nie wysyła.

use crate::gfx::*;
use crate::*;
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[derive(Clone, Default)]
pub struct Limit {
    pub name: String,
    pub pct: f32,
    pub reset: i64,
}

#[derive(Clone, Default)]
pub struct Data {
    pub h5: u64,
    pub d7: u64,
    /// Ostatnie 7 dni, dzisiaj na końcu.
    pub days: [u64; 7],
    pub codex: Vec<Limit>,
}

pub static DATA: Mutex<Option<Data>> = Mutex::new(None);

pub fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

/// Przesunięcie czasu lokalnego względem UTC w sekundach.
fn tz() -> i64 {
    use windows::Win32::System::SystemInformation::{GetLocalTime, GetSystemTime};
    let (l, u) = unsafe { (GetLocalTime(), GetSystemTime()) };
    let mins = |t: windows::Win32::Foundation::SYSTEMTIME| t.wHour as i64 * 60 + t.wMinute as i64;
    let mut d = mins(l) - mins(u);
    if l.wDay != u.wDay {
        let next = l.wDay == u.wDay + 1 || (l.wDay == 1 && u.wDay > 1);
        d += if next { 1440 } else { -1440 };
    }
    (d as f64 / 15.0).round() as i64 * 900
}

/// "2026-12-24T03:25:59.553Z" → sekundy od 1970.
fn iso(s: &str) -> Option<i64> {
    let n = |a: usize, b: usize| s.get(a..b)?.parse::<i64>().ok();
    let (mut y, m, d) = (n(0, 4)?, n(5, 7)?, n(8, 10)?);
    if m <= 2 {
        y -= 1;
    }
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let days = era * 146097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719468;
    Some(days * 86400 + n(11, 13)? * 3600 + n(14, 16)? * 60 + n(17, 19)?)
}

fn after<'a>(s: &'a str, key: &str) -> Option<&'a str> {
    s.find(key).map(|i| &s[i + key.len()..])
}

fn num(s: &str, key: &str) -> Option<f64> {
    let t = after(s, key)?.trim_start();
    let e = t.find(|c: char| !(c.is_ascii_digit() || c == '.' || c == '-')).unwrap_or(t.len());
    t[..e].parse().ok()
}

fn files(dir: &Path, since: SystemTime, out: &mut Vec<PathBuf>) {
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let p = e.path();
        let Ok(m) = e.metadata() else { continue };
        if m.is_dir() {
            files(&p, since, out);
        } else if p.extension().is_some_and(|x| x == "jsonl") && m.modified().map(|t| t > since).unwrap_or(false) {
            out.push(p);
        }
    }
}

#[derive(Default)]
struct Scan {
    /// Dokąd już doczytaliśmy każdy plik.
    pos: HashMap<PathBuf, u64>,
    /// Skrót identyfikatora wiadomości → (czas, tokeny). Ta sama wiadomość bywa zapisana kilka razy.
    msgs: HashMap<u64, (i64, u64)>,
}

fn hash(s: &str) -> u64 {
    s.bytes().fold(0xcbf29ce484222325, |h, b| (h ^ b as u64).wrapping_mul(0x100000001b3))
}

impl Scan {
    fn claude_line(&mut self, l: &str) {
        let Some(u) = after(l, "\"usage\":{") else { return };
        let Some(t) = after(l, "\"timestamp\":\"").and_then(iso) else { return };
        let Some(id) = after(l, "\"id\":\"msg_").and_then(|s| s.split('"').next()) else { return };
        // Bez odczytów z pamięci podręcznej: są wielokrotnie tańsze i zagłuszyłyby resztę.
        let sum = ["\"input_tokens\":", "\"cache_creation_input_tokens\":", "\"output_tokens\":"]
            .iter()
            .filter_map(|k| num(u, k))
            .sum::<f64>() as u64;
        self.msgs.insert(hash(id), (t, sum));
    }

    fn claude(&mut self, home: &str, since: SystemTime) {
        let mut list = vec![];
        files(&Path::new(home).join(".claude\\projects"), since, &mut list);
        for p in list {
            let at = self.pos.get(&p).copied().unwrap_or(0);
            let Ok(mut f) = std::fs::File::open(&p) else { continue };
            let len = f.metadata().map(|m| m.len()).unwrap_or(0);
            if len <= at || f.seek(SeekFrom::Start(at)).is_err() {
                continue;
            }
            let mut rd = BufReader::with_capacity(64 * 1024, f);
            let (mut buf, mut done) = (Vec::new(), at);
            while let Ok(n) = rd.read_until(b'\n', &mut buf) {
                if n == 0 || buf.last() != Some(&b'\n') {
                    break; // niedokończony wiersz doczytamy następnym razem
                }
                done += n as u64;
                if let Ok(s) = std::str::from_utf8(&buf) {
                    if s.contains("\"type\":\"assistant\"") {
                        self.claude_line(s);
                    }
                }
                buf.clear();
                buf.shrink_to(256 * 1024);
            }
            self.pos.insert(p, done);
        }
    }
}

fn codex(home: &str, since: SystemTime) -> Vec<Limit> {
    let mut list = vec![];
    files(&Path::new(home).join(".codex\\sessions"), since, &mut list);
    list.sort_by_key(|p| std::fs::metadata(p).and_then(|m| m.modified()).ok());
    let Some(text) = list.last().and_then(|p| std::fs::read_to_string(p).ok()) else { return vec![] };
    let Some(line) = text.lines().rev().find(|l| l.contains("\"used_percent\"")) else { return vec![] };
    let mut out = vec![];
    for key in ["\"secondary\":{", "\"primary\":{"] {
        let Some(s) = after(line, key).and_then(|s| s.split('}').next()) else { continue };
        let Some(pct) = num(s, "\"used_percent\":") else { continue };
        let mins = num(s, "\"window_minutes\":").unwrap_or(0.0) as i64;
        let name = match mins {
            10080 => "Tydzień".into(),
            m if m > 0 => format!("{} godz.", (m + 30) / 60),
            _ => "Limit".into(),
        };
        out.push(Limit { name, pct: pct as f32, reset: num(s, "\"resets_at\":").unwrap_or(0.0) as i64 });
    }
    out
}

pub fn start() {
    let _ = std::thread::Builder::new().stack_size(256 * 1024).spawn(|| {
        let home = std::env::var("USERPROFILE").unwrap_or_default();
        let mut sc = Scan::default();
        loop {
            let since = SystemTime::now() - Duration::from_secs(8 * 86400);
            sc.claude(&home, since);
            let t = now();
            sc.msgs.retain(|_, m| m.0 > t - 8 * 86400);
            sc.pos.retain(|p, _| p.exists());
            let off = tz();
            let today = (t + off).div_euclid(86400);
            let mut d = Data { codex: codex(&home, since), ..Default::default() };
            for (at, n) in sc.msgs.values() {
                if *at > t - 5 * 3600 {
                    d.h5 += n;
                }
                let age = today - (at + off).div_euclid(86400);
                if (0..7).contains(&age) {
                    d.days[6 - age as usize] += n;
                    d.d7 += n;
                }
            }
            *DATA.lock().unwrap() = Some(d);
            post(M_AI, 0, 0);
            std::thread::sleep(Duration::from_secs(60));
        }
    });
}

pub fn short(n: u64) -> String {
    match n {
        0..=999 => n.to_string(),
        1000..=999_999 => format!("{} tys.", n / 1000),
        _ => format!("{:.1} mln", n as f64 / 1e6).replace('.', ","),
    }
}

/// Mała iskra – ikona zużycia AI.
pub fn spark(s: &Surface, cx: f32, cy: f32, rad: f32) {
    for i in 0..4 {
        let a = i as f32 * std::f32::consts::FRAC_PI_4 + 0.2;
        let (dx, dy) = (a.cos() * rad, a.sin() * rad);
        s.line((cx - dx, cy - dy), (cx + dx, cy + dy), 1.8, ORANGE);
    }
}

fn until(t: i64) -> String {
    let m = (t - now()) / 60;
    match m {
        i64::MIN..=0 => String::new(),
        1..=59 => format!("reset za {m} min"),
        60..=2879 => format!("reset za {} godz. {} min", m / 60, m % 60),
        _ => format!("reset za {} dni", m / 1440),
    }
}

pub const W: f32 = 372.0;

pub fn height(d: &Data) -> f32 {
    if d.codex.is_empty() { 262.0 } else { 390.0 }
}

pub fn draw(p: &mut Popup, g: &Gfx, d: &Data) {
    let h = height(d);
    p.begin();
    let s = &p.surf;
    let t = font(13.0, 400);
    let b = font(13.0, 600);
    s.text(g, "Zużycie AI", r(20.0, 12.0, 200.0, 20.0), font(12.0, 500), DIM);

    s.rrect(r(20.0, 42.0, 28.0, 28.0), 8.0, [0.88, 0.50, 0.35, 0.22]);
    spark(s, 34.0, 56.0, 8.0);
    s.text(g, "Claude Code", r(58.0, 42.0, 200.0, 28.0), font(15.0, 600), WHITE);

    for (i, (name, v, c)) in [("Ostatnie 5 godz.", d.h5, ICE), ("Ostatnie 7 dni", d.d7, BLUE)].into_iter().enumerate() {
        let y = 80.0 + i as f32 * 24.0;
        s.dot(27.0, y + 11.0, 4.0, c);
        s.text(g, name, r(40.0, y, 160.0, 22.0), t, WHITE);
        s.text(g, &format!("{} tokenów", short(v)), r(180.0, y, W - 200.0, 22.0), b.al(Al::Right), WHITE);
    }

    // Słupki z ostatnich siedmiu dni
    let max = d.days.iter().copied().max().unwrap_or(0).max(1) as f32;
    let wday = ((now() + tz()).div_euclid(86400) + 4).rem_euclid(7) as usize; // 0 = niedziela
    let cw = (W - 40.0) / 7.0;
    for (i, v) in d.days.iter().enumerate() {
        let x = 20.0 + i as f32 * cw;
        let bh = (*v as f32 / max * 58.0).max(3.0);
        let col = r(x + 7.0, 202.0 - bh, cw - 14.0, bh);
        s.rrect(col, 4.0f32.min(bh / 2.0), if i == 6 { BLUE } else { [0.68, 0.86, 0.98, 0.42] });
        let name = ["nd", "pn", "wt", "śr", "cz", "pt", "sb"][(wday + 1 + i) % 7];
        let c = if i == 6 { WHITE } else { DIM };
        s.text(g, name, r(x, 206.0, cw, 18.0), font(11.0, 500).al(Al::Center), c);
    }
    let note = font(11.0, 400);
    s.text(g, "Z lokalnych logów, bez odczytów z pamięci podręcznej", r(20.0, 230.0, W - 40.0, 18.0), note, FAINT);

    if !d.codex.is_empty() {
        s.text(g, "Codex", r(20.0, 256.0, 200.0, 28.0), font(15.0, 600), WHITE);
        let (cx, cy) = (62.0, 334.0);
        for (i, l) in d.codex.iter().enumerate() {
            let c = [BLUE, ICE][i % 2];
            let rad = 36.0 - i as f32 * 10.0;
            s.circle(cx, cy, rad, 6.5, [1.0, 1.0, 1.0, 0.12]);
            s.ring(cx, cy, rad, 6.5, (l.pct / 100.0).clamp(0.0, 1.0), c);
            let y = 306.0 + i as f32 * 26.0;
            s.dot(122.0, y + 11.0, 4.0, c);
            s.text(g, &format!("{}  {:.0}%", l.name, l.pct), r(134.0, y, 130.0, 22.0), b, WHITE);
            s.text(g, &until(l.reset), r(220.0, y, W - 240.0, 22.0), font(12.0, 400).al(Al::Right), DIM);
        }
    }
    let _ = h;
    p.end();
}
