//! Okno szybkich ustawień: internet, Bluetooth, mikrofon, głośność, wyjścia dźwięku i głośność aplikacji.

use crate::gfx::*;
use crate::*;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::sync::mpsc::Sender;
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub const W: f32 = 384.0;
const PAD: f32 = 16.0;
/// Tyle aplikacji pokazujemy w mikserze, żeby okno nie urosło ponad ekran.
const APPS: usize = 5;

/// Ostatni stan i wysokość, żeby okno otwierało się od razu wypełnione, zanim przyjdą świeże dane.
static LAST: Mutex<Option<(sound::Snapshot, net::Snapshot)>> = Mutex::new(None);
static HEIGHT: AtomicU32 = AtomicU32::new(430);

pub fn height() -> f32 {
    HEIGHT.load(Relaxed) as f32
}

#[derive(Clone, PartialEq)]
enum Target {
    Master,
    App(String),
}

#[derive(Clone, PartialEq)]
enum Hit {
    Net,
    Bt,
    Mic,
    Tray,
    Mute,
    Slide(Target),
    AppMute(String),
    /// Rozwiń listę: false = wyjścia, true = wejścia.
    List(bool),
    Output(String),
    Input(String),
    SoundSettings,
    WinQuick,
}

pub enum Act {
    Run(&'static str),
    Tray,
    WinQuick,
}

pub struct Quick {
    sound: Sender<sound::Cmd>,
    net: Sender<net::Cmd>,
    snd: sound::Snapshot,
    lan: net::Snapshot,
    hits: Vec<(R, Hit)>,
    drag: Option<(Target, R)>,
    list: Option<bool>,
    /// Czy przyszły już prawdziwe dane o dźwięku.
    ready: bool,
    /// Ile aplikacji i czy wykres sieci mieści się na tym ekranie.
    fit: (usize, bool),
    /// Bluetooth właśnie się przełącza na tę wartość (potrafi to trwać kilka sekund).
    bt_to: Option<(bool, Instant)>,
    /// Kiedy sprawdzić, czy Windows przyjął zmianę dźwięku.
    check: Option<Instant>,
    /// Okno zmieniło wysokość pod nieruchomym kursorem: następny klik w tym samym miejscu trafiłby
    /// w coś innego. Zamiast tego zwija lub rozwija tę samą listę (Some) albo nic nie robi (None).
    hold: Option<(POINT, Option<bool>, Instant)>,
    /// Lista kliknięta przed chwilą.
    toggled: Option<bool>,
}

impl Drop for Quick {
    fn drop(&mut self) {
        if self.ready {
            self.lan.hist = vec![];
            *LAST.lock().unwrap() = Some((std::mem::take(&mut self.snd), std::mem::take(&mut self.lan)));
        }
    }
}

fn volume_glyph(v: f32, mute: bool) -> &'static str {
    match v {
        _ if mute => "\u{E74F}",
        v if v < 0.01 => "\u{E992}",
        v if v < 0.34 => "\u{E993}",
        v if v < 0.67 => "\u{E994}",
        _ => "\u{E995}",
    }
}

/// „Głośniki (Volt 1)" → ("Głośniki", "Volt 1"). Nazwy miewają kilka nawiasów, więc szukamy
/// tego, który otwiera ostatni.
fn split_name(n: &str) -> (&str, &str) {
    let mut depth = 0;
    if n.ends_with(')') {
        for (i, c) in n.char_indices().rev() {
            depth += (c == ')') as i32 - (c == '(') as i32;
            if depth == 0 {
                return match n[..i].strip_suffix(' ') {
                    Some(a) => (a, &n[i + 1..n.len() - 1]),
                    None => (n, ""),
                };
            }
        }
    }
    (n, "")
}

impl Quick {
    pub fn new() -> Quick {
        let (snd, lan) = LAST.lock().unwrap().take().unwrap_or_default();
        let mut q = Quick {
            sound: sound::start(),
            net: net::start(),
            snd,
            lan,
            hits: vec![],
            drag: None,
            list: None,
            ready: false,
            fit: (APPS, true),
            bt_to: None,
            check: None,
            hold: None,
            toggled: None,
        };
        q.sync_sound();
        q.sync_net();
        q
    }

    pub fn sync_net(&mut self) {
        let Some(n) = net::STATE.lock().unwrap().clone() else { return };
        self.lan = n;
        if let Some((want, t)) = self.bt_to {
            if self.lan.bt == Some(want) || t.elapsed() > Duration::from_secs(10) {
                self.bt_to = None;
            }
        }
    }

    /// Co sekundę: jeśli Windows nie przyjął zmiany, wróć do prawdziwego stanu.
    pub fn recheck(&mut self) {
        if self.check.is_some_and(|t| t.elapsed() > Duration::from_millis(1200)) && self.drag.is_none() {
            self.check = None;
            self.sync_sound();
        }
        if self.bt_to.is_some_and(|b| b.1.elapsed() > Duration::from_secs(10)) {
            self.sync_net();
        }
    }

    /// Przejmuje świeże dane. W trakcie przeciągania suwaka jego wartość wyznacza mysz.
    pub fn sync_sound(&mut self) {
        let Some(mut s) = sound::STATE.lock().unwrap().clone() else { return };
        match &self.drag {
            Some((Target::Master, _)) => s.vol = self.snd.vol,
            Some((Target::App(k), _)) => {
                let old = self.snd.sessions.iter().find(|x| x.key == *k).map(|x| x.vol);
                if let (Some(v), Some(x)) = (old, s.sessions.iter_mut().find(|x| x.key == *k)) {
                    x.vol = v;
                }
            }
            None => {}
        }
        self.snd = s;
        self.ready = true;
    }

    fn hit(&self, m: Option<(f32, f32)>) -> Option<Hit> {
        let (x, y) = m?;
        self.hits.iter().rev().find(|(a, _)| a.has(x, y)).map(|h| h.1.clone())
    }

    fn slide_to(&mut self, x: f32) {
        let Some((t, a)) = &self.drag else { return };
        let v = ((x - a.x) / a.w).clamp(0.0, 1.0);
        match t {
            Target::Master => {
                self.snd.vol = v;
                let _ = self.sound.send(sound::Cmd::Volume(v));
                if self.snd.mute && v > 0.0 {
                    self.snd.mute = false;
                    let _ = self.sound.send(sound::Cmd::Mute(false));
                }
            }
            Target::App(k) => {
                if let Some(s) = self.snd.sessions.iter_mut().find(|s| s.key == *k) {
                    s.vol = v;
                }
                let _ = self.sound.send(sound::Cmd::AppVolume(k.clone(), v));
            }
        }
    }

    pub fn dragging(&self) -> bool {
        self.drag.is_some()
    }

    /// Klik w miejscu, z którego właśnie uciekła zawartość okna.
    fn held(&self) -> Option<Option<bool>> {
        let (at, list, t) = self.hold?;
        let fresh = list.is_some() || t.elapsed() < Duration::from_millis(600);
        (at == cursor() && fresh).then_some(list)
    }

    pub fn press(&mut self, x: f32, y: f32) {
        if self.held().is_some() {
            return;
        }
        if let Some(Hit::Slide(t)) = self.hit(Some((x, y))) {
            if let Some(a) = self.hits.iter().find(|h| h.1 == Hit::Slide(t.clone())).map(|h| h.0) {
                // Pole kliknięcia jest szersze od samej ścieżki o promień gałki.
                self.drag = Some((t, r(a.x + 8.0, a.y, a.w - 16.0, a.h)));
                self.slide_to(x);
            }
        }
    }

    pub fn moved(&mut self, x: f32) {
        self.slide_to(x);
    }

    pub fn drop_slider(&mut self) {
        self.drag = None;
        self.check = Some(Instant::now());
    }

    pub fn wheel(&mut self, d: f32, m: Option<(f32, f32)>) {
        self.check = Some(Instant::now());
        let send = &self.sound;
        if let Some(Hit::Slide(Target::App(k)) | Hit::AppMute(k)) = self.hit(m) {
            if let Some(s) = self.snd.sessions.iter_mut().find(|s| s.key == k) {
                s.vol = (s.vol + d * 0.02).clamp(0.0, 1.0);
                let _ = send.send(sound::Cmd::AppVolume(k, s.vol));
            }
        } else {
            self.snd.vol = (self.snd.vol + d * 0.02).clamp(0.0, 1.0);
            let _ = send.send(sound::Cmd::Volume(self.snd.vol));
        }
    }

    pub fn click(&mut self, x: f32, y: f32) -> Option<Act> {
        self.check = Some(Instant::now());
        if self.drag.take().is_some() {
            return None;
        }
        if let Some(list) = self.held() {
            if let Some(i) = list {
                self.list = if self.list == Some(i) { None } else { Some(i) };
                self.toggled = Some(i);
            }
            return None;
        }
        let send = |c| {
            let _ = self.sound.send(c);
        };
        match self.hit(Some((x, y)))? {
            Hit::Net => return Some(Act::Run("ms-settings:network")),
            Hit::SoundSettings => return Some(Act::Run("ms-settings:sound")),
            Hit::Tray => return Some(Act::Tray),
            Hit::WinQuick => return Some(Act::WinQuick),
            Hit::Bt if self.bt_to.is_some() => {}
            Hit::Bt => match self.lan.bt {
                Some(on) => {
                    self.bt_to = Some((!on, Instant::now()));
                    let _ = self.net.send(net::Cmd::Bluetooth(!on));
                }
                None => return Some(Act::Run("ms-settings:bluetooth")),
            },
            Hit::Mic => match self.snd.mic {
                Some(m) => {
                    self.snd.mic = Some(!m);
                    send(sound::Cmd::MicMute(!m));
                }
                None => return Some(Act::Run("ms-settings:sound")),
            },
            Hit::Mute => {
                self.snd.mute = !self.snd.mute;
                send(sound::Cmd::Mute(self.snd.mute));
            }
            Hit::AppMute(k) => {
                if let Some(s) = self.snd.sessions.iter_mut().find(|s| s.key == k) {
                    s.mute = !s.mute;
                    send(sound::Cmd::AppMute(k, s.mute));
                }
            }
            Hit::List(i) => {
                self.list = if self.list == Some(i) { None } else { Some(i) };
                self.toggled = Some(i);
            }
            Hit::Output(id) => {
                self.snd.outputs.iter_mut().for_each(|d| d.default = d.id == id);
                self.list = None;
                send(sound::Cmd::Output(id));
            }
            Hit::Input(id) => {
                self.snd.inputs.iter_mut().for_each(|d| d.default = d.id == id);
                self.list = None;
                send(sound::Cmd::Input(id));
            }
            Hit::Slide(_) => {}
        }
        None
    }

    pub fn draw(&mut self, p: &mut Popup, g: &Gfx, icons: &images::Icons, wall: Option<&Img>) {
        self.fit = (APPS, true);
        let mut h = self.paint(p, g, icons);
        // Na małym ekranie najpierw znika wykres sieci, potem kolejne aplikacje.
        while h > p.room() && self.fit != (0, false) {
            self.fit = if self.fit.1 { (APPS, false) } else { (self.fit.0 - 1, false) };
            h = self.paint(p, g, icons);
        }
        let toggled = self.toggled.take();
        // Lista aplikacji i urządzeń zmienia wysokość: dopasuj okno i narysuj jeszcze raz.
        if self.ready && self.list.is_none() {
            HEIGHT.store(h as u32, Relaxed);
        }
        if self.ready && (h - p.h).abs() > 0.5 && p.resize(g, p.w, h, wall).is_ok() {
            self.hold = Some((cursor(), toggled, Instant::now()));
            self.paint(p, g, icons);
        }
    }

    fn slider(&mut self, s: &Surface, a: R, v: f32, mute: bool, t: Target, m: Option<(f32, f32)>) {
        let hot = m.is_some_and(|(x, y)| a.has(x, y)) || self.drag.as_ref().is_some_and(|d| d.0 == t);
        let tr = r(a.x + 8.0, a.y + a.h / 2.0 - 3.0, a.w - 16.0, 6.0);
        s.rrect(tr, 3.0, [1.0, 1.0, 1.0, 0.16]);
        let c = if mute { FAINT } else { BLUE };
        let w = tr.w * v.clamp(0.0, 1.0);
        s.rrect(r(tr.x, tr.y, w.max(6.0), 6.0), 3.0, c);
        s.dot(tr.x + w, a.y + a.h / 2.0, if hot { 8.5 } else { 7.0 }, if mute { [0.72, 0.72, 0.74, 1.0] } else { WHITE });
        self.hits.push((a, Hit::Slide(t)));
    }

    /// Rysuje całość i zwraca potrzebną wysokość okna.
    fn paint(&mut self, p: &Popup, g: &Gfx, icons: &images::Icons) -> f32 {
        let hover = self.hit(p.mouse);
        self.hits.clear();
        p.begin();
        let s = &p.surf;
        let small = font(11.5, 400);
        let mut y = PAD;

        // ---------- Kafelki ----------
        let lan = self.lan.clone();
        let main = lan.links.iter().find(|l| l.main).or(lan.links.first());
        let vpn = main.filter(|l| l.kind == net::Kind::Vpn);
        let (net_gl, net_name) = match main.map(|l| l.kind) {
            Some(net::Kind::Wifi) => ("\u{E701}", main.map(|l| l.name.clone()).unwrap_or_default()),
            Some(_) => ("\u{E839}", main.map(|l| l.name.clone()).unwrap_or_default()),
            None => ("\u{F384}", "Internet".to_string()),
        };
        let net_sub = match (lan.online, vpn, main) {
            (true, Some(_), _) => "Połączono przez VPN".to_string(),
            (true, None, Some(l)) if l.speed > 0 => format!("Połączono, {}", net::speed(l.speed)),
            (true, ..) => "Połączono".to_string(),
            (false, _, Some(_)) => "Brak internetu".to_string(),
            _ => "Brak połączenia".to_string(),
        };
        let bt_sub = match (lan.bt, lan.bt_devices.as_slice()) {
            _ if self.bt_to.is_some() => if self.bt_to.is_some_and(|b| b.0) { "Włączanie…" } else { "Wyłączanie…" }.to_string(),
            (None, _) => "Niedostępny".to_string(),
            (Some(false), _) => "Wyłączony".to_string(),
            (_, []) => "Włączony".to_string(),
            (_, [one]) => one.clone(),
            (_, many) => format!("Połączone: {}", many.len()),
        };
        let mic_sub = match self.snd.mic {
            None => "Brak mikrofonu",
            Some(true) => "Wyciszony",
            Some(false) => "Włączony",
        };
        let tw = (W - 2.0 * PAD - 8.0) / 2.0;
        let mic_gl = if self.snd.mic == Some(true) { "\u{F781}" } else { "\u{E720}" };
        let tiles = [
            (net_gl, net_name.as_str(), net_sub.as_str(), lan.online, Hit::Net),
            ("\u{E702}", "Bluetooth", bt_sub.as_str(), self.bt_to.map(|b| b.0).or(lan.bt) == Some(true), Hit::Bt),
            (mic_gl, "Mikrofon", mic_sub, self.snd.mic == Some(false), Hit::Mic),
            ("\u{E71D}", "Aplikacje w tle", "Pokaż ikony", false, Hit::Tray),
        ];
        for (k, (gl, name, sub, on, h)) in tiles.into_iter().enumerate() {
            let a = r(PAD + (k % 2) as f32 * (tw + 8.0), y + (k / 2) as f32 * 62.0, tw, 54.0);
            let hot = hover.as_ref() == Some(&h);
            s.rrect(a, 14.0, if hot { HOVER } else { FILL });
            let c = r(a.x + 10.0, a.y + 10.0, 34.0, 34.0);
            s.rrect(c, 17.0, if on { BLUE } else { HOVER });
            s.text(g, gl, c, glyph(15.0), if on { [0.04, 0.07, 0.11, 1.0] } else { WHITE });
            s.text(g, name, r(a.x + 53.0, a.y + 8.0, tw - 60.0, 20.0), font(13.0, 600), WHITE);
            s.text(g, sub, r(a.x + 53.0, a.y + 27.0, tw - 60.0, 17.0), small, DIM);
            self.hits.push((a, h));
        }
        y += 2.0 * 62.0 + 4.0;

        // ---------- Ruch w sieci ----------
        if main.is_some() && self.fit.1 {
            let a = r(PAD, y, W - 2.0 * PAD, 64.0);
            s.rrect(a, 14.0, [1.0, 1.0, 1.0, 0.045]);
            let max = lan.hist.iter().map(|x| x.0.max(x.1)).max().unwrap_or(0).max(50_000) as f32;
            let gr = r(a.x + 176.0, a.y + 12.0, a.w - 190.0, 40.0);
            let step = gr.w / 39.0;
            for (up, c) in [(true, PURPLE), (false, BLUE)] {
                let pts: Vec<(f32, f32)> = lan
                    .hist
                    .iter()
                    .enumerate()
                    .map(|(i, v)| {
                        let v = if up { v.1 } else { v.0 } as f32 / max;
                        // Pierwiastek, żeby małe wartości też było widać.
                        (gr.right() - (lan.hist.len() - 1 - i) as f32 * step, gr.bottom() - v.sqrt() * gr.h)
                    })
                    .collect();
                for q in pts.windows(2) {
                    s.line(q[0], q[1], 1.6, c);
                }
            }
            for (k, (gl, v, c)) in [("\u{E74B}", lan.down, BLUE), ("\u{E74A}", lan.up, PURPLE)].into_iter().enumerate() {
                let ly = a.y + 6.0 + k as f32 * 18.0;
                s.text(g, gl, r(a.x + 10.0, ly, 18.0, 18.0), glyph(10.0), c);
                s.text(g, &net::rate(v), r(a.x + 32.0, ly, 130.0, 18.0), font(12.0, 600), WHITE);
            }
            let ip = main.map(|l| l.ip.as_str()).unwrap_or_default();
            s.text(g, ip, r(a.x + 12.0, a.y + 42.0, 150.0, 17.0), font(11.0, 400), DIM);
            y += 74.0;
        }

        // ---------- Dźwięk ----------
        s.text(g, "Dźwięk", r(PAD + 4.0, y, 200.0, 20.0), font(12.0, 600), DIM);
        y += 22.0;
        let (vol, mute) = (self.snd.vol, self.snd.mute);
        let b = r(PAD, y, 34.0, 34.0);
        s.rrect(b, 17.0, if hover == Some(Hit::Mute) { HOVER } else { [0.0; 4] });
        s.text(g, volume_glyph(vol, mute), b, glyph(16.0), WHITE);
        self.hits.push((b, Hit::Mute));
        self.slider(s, r(PAD + 38.0, y, W - 2.0 * PAD - 88.0, 34.0), vol, mute, Target::Master, p.mouse);
        let pct = format!("{:.0}%", vol * 100.0);
        s.text(g, &pct, r(W - PAD - 48.0, y, 44.0, 34.0), font(13.0, 600).al(Al::Right), WHITE);
        y += 40.0;

        for (input, gl) in [(false, "\u{E7F5}"), (true, "\u{E720}")] {
            let devs = if input { self.snd.inputs.clone() } else { self.snd.outputs.clone() };
            let Some(cur) = devs.iter().find(|d| d.default).or(devs.first()) else { continue };
            let a = r(PAD, y, W - 2.0 * PAD, 34.0);
            let open = self.list == Some(input);
            let hot = hover == Some(Hit::List(input));
            s.rrect(a, 10.0, if hot || open { HOVER } else { FILL });
            s.text(g, gl, r(a.x + 8.0, a.y, 22.0, a.h), glyph(13.0), DIM);
            let (n, d) = split_name(&cur.name);
            let nw = g.width(n, font(12.5, 600)).min(a.w - 140.0);
            s.text(g, n, r(a.x + 38.0, a.y, nw + 2.0, a.h), font(12.5, 600), WHITE);
            s.text(g, d, r(a.x + 48.0 + nw, a.y, a.w - nw - 80.0, a.h), small, DIM);
            s.text(g, if open { "\u{E70E}" } else { "\u{E70D}" }, r(a.right() - 30.0, a.y, 22.0, a.h), glyph(10.0), DIM);
            self.hits.push((a, Hit::List(input)));
            y += 38.0;
            if !open {
                continue;
            }
            for d in &devs {
                let a = r(PAD + 8.0, y, W - 2.0 * PAD - 16.0, 32.0);
                let h = if input { Hit::Input(d.id.clone()) } else { Hit::Output(d.id.clone()) };
                if hover.as_ref() == Some(&h) {
                    s.rrect(a, 9.0, HOVER);
                }
                if d.default {
                    s.text(g, "\u{E73E}", r(a.x + 6.0, a.y, 20.0, a.h), glyph(11.0), BLUE);
                }
                let c = if d.default { WHITE } else { DIM };
                s.text(g, &d.name, r(a.x + 32.0, a.y, a.w - 40.0, a.h), font(12.0, 500), c);
                self.hits.push((a, h));
                y += 32.0;
            }
            y += 4.0;
        }

        // ---------- Głośność aplikacji ----------
        let apps: Vec<sound::Session> = self.snd.sessions.iter().take(self.fit.0).cloned().collect();
        if !apps.is_empty() {
            y += 6.0;
            s.text(g, "Aplikacje", r(PAD + 4.0, y, 200.0, 20.0), font(12.0, 600), DIM);
            y += 22.0;
        }
        for app in apps {
            let b = r(PAD, y, 34.0, 32.0);
            let h = Hit::AppMute(app.key.clone());
            if hover.as_ref() == Some(&h) {
                s.rrect(b, 10.0, HOVER);
            }
            let i = r(b.x + 7.0, b.y + 6.0, 20.0, 20.0);
            match (!app.icon.is_empty()).then(|| icons.get(&app.icon, 32)).flatten() {
                Some(im) => s.img(&im, i, if app.mute { 0.35 } else { 1.0 }),
                None => s.text(g, volume_glyph(app.vol, app.mute), i, glyph(14.0), WHITE),
            }
            self.hits.push((b, h));
            let c = if app.mute { FAINT } else { WHITE };
            s.text(g, &app.name, r(PAD + 42.0, y, 116.0, 32.0), font(12.5, 500), c);
            let a = r(PAD + 160.0, y, W - 2.0 * PAD - 160.0 - 46.0, 32.0);
            self.slider(s, a, app.vol, app.mute, Target::App(app.key.clone()), p.mouse);
            let pct = if app.mute { "cisza".to_string() } else { format!("{:.0}%", app.vol * 100.0) };
            s.text(g, &pct, r(W - PAD - 48.0, y, 44.0, 32.0), font(11.5, 500).al(Al::Right), DIM);
            y += 34.0;
        }

        // ---------- Stopka ----------
        y += 8.0;
        for (k, (gl, t, h)) in
            [("\u{E713}", "Ustawienia dźwięku", Hit::SoundSettings), ("\u{E9E9}", "Okno Windows", Hit::WinQuick)]
                .into_iter()
                .enumerate()
        {
            let b = r(PAD + k as f32 * (tw + 8.0), y, tw, 34.0);
            s.rrect(b, 10.0, if hover.as_ref() == Some(&h) { HOVER } else { FILL });
            s.text(g, gl, r(b.x + 8.0, b.y, 24.0, b.h), glyph(13.0), DIM);
            s.text(g, t, r(b.x + 36.0, b.y, b.w - 40.0, b.h), font(12.5, 500), WHITE);
            self.hits.push((b, h));
        }
        p.end();
        y + 34.0 + PAD
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::channel;

    fn bare() -> (Quick, std::sync::mpsc::Receiver<sound::Cmd>, std::sync::mpsc::Receiver<net::Cmd>) {
        let ((sound, a), (net, b)) = (channel(), channel());
        let q = Quick {
            sound,
            net,
            snd: Default::default(),
            lan: Default::default(),
            hits: vec![],
            drag: None,
            list: None,
            ready: false,
            fit: (APPS, true),
            bt_to: None,
            check: None,
            hold: None,
            toggled: None,
        };
        (q, a, b)
    }

    #[test]
    fn drugi_klik_zwija_liste_zamiast_zmieniac_urzadzenie() {
        let (mut q, rx, _net) = bare();
        q.list = Some(false);
        // Po rozwinięciu pod kursorem leży już ostatnie urządzenie z listy.
        q.hits = vec![(r(0.0, 0.0, 100.0, 30.0), Hit::Output("inny monitor".into()))];
        q.hold = Some((cursor(), Some(false), Instant::now()));
        q.click(10.0, 10.0);
        assert_eq!(q.list, None);
        assert!(rx.try_recv().is_err());
        // Po poruszeniu myszą klik znowu wybiera urządzenie.
        q.hold = Some((POINT { x: -9999, y: -9999 }, Some(false), Instant::now()));
        q.click(10.0, 10.0);
        assert!(matches!(rx.try_recv(), Ok(sound::Cmd::Output(id)) if id == "inny monitor"));
    }

    #[test]
    fn bluetooth_czeka_na_koniec_przelaczania() {
        let (mut q, _snd, rx) = bare();
        q.lan.bt = Some(true);
        q.hits = vec![(r(0.0, 0.0, 100.0, 30.0), Hit::Bt)];
        q.click(10.0, 10.0);
        q.click(10.0, 10.0);
        assert!(matches!(rx.try_recv(), Ok(net::Cmd::Bluetooth(false))));
        assert!(rx.try_recv().is_err(), "drugi klik w trakcie nie wysyła nic");
    }

    #[test]
    fn nazwy_urzadzen() {
        assert_eq!(split_name("MONITOR L/R (Volt 1)"), ("MONITOR L/R", "Volt 1"));
        assert_eq!(split_name("Speakers (3- DualSense Wireless Controller)"), ("Speakers", "3- DualSense Wireless Controller"));
        assert_eq!(split_name("Głośniki"), ("Głośniki", ""));
        assert_eq!(
            split_name("Digital Audio (S/PDIF) (High Definition Audio Device)"),
            ("Digital Audio (S/PDIF)", "High Definition Audio Device")
        );
        assert_eq!(split_name("X (Foo (R) Audio)"), ("X", "Foo (R) Audio"));
        assert_eq!(split_name("(a)"), ("(a)", ""));
    }
}
