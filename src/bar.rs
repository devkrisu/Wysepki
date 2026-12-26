//! Pasek z wysepkami.

use crate::gfx::*;
use crate::*;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Hit {
    Ram,
    Cpu,
    Clock,
    Status,
    Music,
    Toggle,
    Prev,
    Next,
    Start,
    App(usize),
    Ai,
    Tray,
}

pub const H: f32 = 34.0;
const GAP: f32 = 7.0;
const N: usize = 7;
/// Jak mocno przyciemniać tapetę pod wysepkami (0..1).
const DARK: f32 = 0.60;

pub struct Bar {
    pub hwnd: HWND,
    pub mon: RECT,
    pub scale: f32,
    pub surf: Surface,
    pub hits: Vec<(R, Hit)>,
    pub mouse: Option<(f32, f32)>,
    pub hidden: bool,
    pub wall: Option<Img>,
    widths: [f32; N],
    eq: [f32; 5],
    /// Wysepka z muzyką i miejsce na jej słupki.
    eq_at: Option<(R, R)>,
}

impl Bar {
    pub fn new(g: &Gfx, hwnd: HWND, mon: RECT, scale: f32) -> windows::core::Result<Bar> {
        let (w, h) = (mon.right - mon.left, (48.0 * scale) as i32);
        Ok(Bar {
            hwnd,
            mon,
            scale,
            surf: Surface::new(g, w, h, scale)?,
            hits: vec![],
            mouse: None,
            hidden: false,
            wall: images::wallpaper(mon),
            widths: [0.0; N],
            eq: [0.0; 5],
            eq_at: None,
        })
    }

    pub fn size(&self) -> (f32, f32) {
        ((self.mon.right - self.mon.left) as f32 / self.scale, (self.mon.bottom - self.mon.top) as f32 / self.scale)
    }

    /// Środek przycisku – tam ma stanąć okno, które otwiera.
    pub fn anchor(&self, h: Hit) -> f32 {
        self.hits.iter().find(|x| x.1 == h).map(|(a, _)| a.x + a.w / 2.0).unwrap_or(self.size().0 / 2.0)
    }

    pub fn hit(&self) -> Option<Hit> {
        let (x, y) = self.mouse?;
        // Od końca: przyciski leżą na wysepkach.
        self.hits.iter().rev().find(|(a, _)| a.has(x, y)).map(|h| h.1)
    }

    fn draw_eq(s: &Surface, eq: &[f32; 5], a: R, playing: bool) {
        for (k, e) in eq.iter().enumerate() {
            let h = 3.0 + e * 13.0;
            let q = r(a.x + 1.0 + k as f32 * 5.0, a.y + (a.h - h) / 2.0, 3.0, h);
            s.rrect(q, 1.5, [0.93, 0.84, 0.62, if playing { 1.0 } else { 0.5 }]);
        }
    }

    /// Klatka słupków muzyki: odrysowuje tylko ich mały prostokąt.
    pub fn beat(&mut self, peak: f32, frame: u32) {
        let Some((pill, area)) = self.eq_at.filter(|_| !self.hidden) else { return };
        for (i, e) in self.eq.iter_mut().enumerate() {
            let wob = ((frame as f32 * 0.9 + i as f32 * 2.1).sin() * 0.5 + 0.5) * 0.65 + 0.35;
            *e += (peak.sqrt() * wob - *e) * 0.5;
        }
        let (mw, mh) = self.size();
        let s = &self.surf;
        s.begin_part(area);
        s.glass(pill, H / 2.0, (0.0, mh - s.h as f32 / s.scale), (mw, mh), DARK);
        Self::draw_eq(s, &self.eq, area, true);
        s.end_part(self.hwnd, area);
    }

    /// Rysuje pasek. Zwraca true, jeśli animacja jeszcze trwa.
    pub fn draw(&mut self, a: &App) -> bool {
        if self.hidden {
            return false;
        }
        let g = &a.g;
        let bold = font(13.0, 600);
        let norm = font(13.0, 400);
        let hover = self.hit();

        let ram = (format!("{}%", a.sys.mem), format!("{:.1} GB", a.sys.mem_gb).replace('.', ","));
        let cpu = format!("{:.0}%", a.sys.cpu);
        let (date, time) = sys::clock();
        let now = media::NOW.lock().unwrap().clone();
        let ai = a.ai_label();
        let on_music = matches!(hover, Some(Hit::Music | Hit::Toggle | Hit::Prev | Hit::Next));

        let ram_w = g.width(&ram.1, norm);
        let date_w = g.width(&date, norm);
        let time_w = g.width(&time, bold);
        let bat = a.sys.battery.map(|b| format!("{b}%"));
        let bat_w = bat.as_ref().map(|b| g.width(b, bold) + 8.0).unwrap_or(0.0);
        let title_w = now.as_ref().map(|n| g.width(&n.title, bold).clamp(40.0, 170.0)).unwrap_or(0.0);
        let want: [f32; N] = [
            10.0 + 18.0 + 6.0 + 34.0 + ram_w + 10.0 + 30.0 + 12.0,
            10.0 + 18.0 + 6.0 + 38.0 + 34.0 + 12.0,
            12.0 + date_w + 7.0 + time_w + 10.0 + 20.0 + 22.0 + bat_w + 10.0,
            if now.is_some() { 5.0 + 24.0 + 9.0 + title_w + 10.0 + if on_music { 84.0 } else { 26.0 } + 8.0 } else { 0.0 },
            6.0 + 30.0 * (a.apps.len() + 1) as f32 + 6.0,
            if ai.is_empty() { 0.0 } else { 10.0 + 18.0 + 6.0 + g.width(&ai, bold) + 13.0 },
            34.0,
        ];
        let first = self.widths[4] == 0.0;
        let mut moving = false;
        for i in 0..N {
            let d = want[i] - self.widths[i];
            if first || d.abs() < 0.6 {
                self.widths[i] = want[i];
            } else {
                self.widths[i] += d * 0.24;
                moving = true;
            }
        }
        if !now.as_ref().is_some_and(|n| n.playing) {
            self.eq = [0.0; 5];
        }
        self.eq_at = None;

        let (mw, mh) = self.size();
        let s = &mut self.surf;
        if let Some(w) = &self.wall {
            s.set_wall(w);
        }
        let (bw, bh) = (s.w as f32 / s.scale, s.h as f32 / s.scale);
        let used: Vec<usize> = (0..N).filter(|i| self.widths[*i] > 1.0).collect();
        let total: f32 = used.iter().map(|i| self.widths[*i]).sum::<f32>() + GAP * (used.len() - 1) as f32;
        let mut x = ((bw - total) / 2.0).max(4.0);
        let y = (bh - H) / 2.0;
        let hits = &mut self.hits;
        hits.clear();

        s.begin();
        for i in used {
            let p = r(x, y, self.widths[i], H);
            x += p.w + GAP;
            s.glass(p, H / 2.0, (0.0, mh - bh), (mw, mh), DARK);
            let lit = match (i, hover) {
                (0, Some(Hit::Ram)) | (1, Some(Hit::Cpu)) | (5, Some(Hit::Ai)) | (6, Some(Hit::Tray)) => true,
                _ => false,
            };
            if lit {
                s.rrect(p, H / 2.0, FILL);
            }
            s.clip(p);
            let icon = |gl: &str, x: f32, size: f32, c: C| s.text(g, gl, r(x, y, 18.0, H), glyph(size), c);
            match i {
                0 => {
                    icon("\u{EEA0}", p.x + 10.0, 15.0, PURPLE);
                    s.text(g, &ram.0, r(p.x + 34.0, y, 40.0, H), bold, WHITE);
                    s.text(g, &ram.1, r(p.x + 68.0, y, ram_w + 2.0, H), norm, DIM);
                    let t = r(p.x + 78.0 + ram_w, y + H / 2.0 - 3.0, 30.0, 6.0);
                    s.rrect(t, 3.0, [1.0, 1.0, 1.0, 0.16]);
                    let part = (a.sys.mem as f32 / 100.0 * t.w).max(6.0);
                    s.rrect(r(t.x, t.y, part, t.h), 3.0, if a.sys.mem > 88 { AMBER } else { ICE });
                    hits.push((p, Hit::Ram));
                }
                1 => {
                    icon("\u{EEA1}", p.x + 10.0, 15.0, BLUE);
                    s.text(g, &cpu, r(p.x + 34.0, y, 40.0, H), bold, WHITE);
                    let (gx, gy) = (p.x + 72.0, y + H / 2.0 + 6.0);
                    let step = 34.0 / 13.0;
                    let pts: Vec<(f32, f32)> = a
                        .sys
                        .hist
                        .iter()
                        .enumerate()
                        .map(|(i, v)| (gx + (14 - a.sys.hist.len() + i) as f32 * step, gy - v / 100.0 * 12.0))
                        .collect();
                    for q in pts.windows(2) {
                        s.line(q[0], q[1], 1.6, ICE);
                    }
                    hits.push((p, Hit::Cpu));
                }
                2 => {
                    let split = p.x + 12.0 + date_w + 7.0 + time_w + 5.0;
                    let left = r(p.x, y, split - p.x, H);
                    let right = r(split, y, p.right() - split, H);
                    for (q, h) in [(left, Hit::Clock), (right, Hit::Status)] {
                        if hover == Some(h) {
                            s.rrect(q.inset(3.0), H / 2.0 - 3.0, FILL);
                        }
                        hits.push((q, h));
                    }
                    s.text(g, &date, r(p.x + 12.0, y, date_w + 2.0, H), norm, DIM);
                    s.text(g, &time, r(p.x + 19.0 + date_w, y, time_w + 2.0, H), bold, WHITE);
                    let net = match a.sys.net {
                        Some(true) => "\u{E701}",
                        Some(false) => "\u{E839}",
                        None => "\u{F384}",
                    };
                    icon(net, split + 5.0, 14.0, WHITE);
                    let vol = match (a.sys.mute, a.sys.vol) {
                        (true, _) => "\u{E74F}",
                        (_, v) if v < 0.01 => "\u{E992}",
                        (_, v) if v < 0.34 => "\u{E993}",
                        (_, v) if v < 0.67 => "\u{E994}",
                        _ => "\u{E995}",
                    };
                    icon(vol, split + 27.0, 14.0, WHITE);
                    if let Some(b) = &bat {
                        s.text(g, b, r(split + 50.0, y, bat_w, H), bold, WHITE);
                    }
                }
                3 => {
                    let Some(n) = &now else {
                        s.unclip();
                        continue;
                    };
                    hits.push((p, Hit::Music));
                    let c = r(p.x + 5.0, y + 5.0, 24.0, 24.0);
                    match &n.cover {
                        Some(i) => s.img(i, c, 1.0),
                        None => {
                            s.rrect(c, 7.0, HOVER);
                            s.text(g, "\u{E8D6}", c, glyph(13.0), WHITE);
                        }
                    }
                    s.text(g, &n.title, r(p.x + 38.0, y, title_w + 2.0, H), bold, WHITE);
                    let cx = p.x + 48.0 + title_w;
                    if on_music {
                        let play = if n.playing { "\u{F8AE}" } else { "\u{F5B0}" };
                        for (k, (gl, h)) in
                            [("\u{F8AC}", Hit::Prev), (play, Hit::Toggle), ("\u{F8AD}", Hit::Next)].into_iter().enumerate()
                        {
                            let b = r(cx + k as f32 * 28.0, y + 4.0, 26.0, 26.0);
                            if hover == Some(h) {
                                s.rrect(b, 13.0, HOVER);
                            }
                            s.text(g, gl, b, glyph(13.0), WHITE);
                            hits.push((b, h));
                        }
                    } else {
                        // Całe piksele, żeby wycinek nie zostawiał szwów.
                        let area = r(cx.floor() - 1.0, y + 6.0, 27.0, H - 12.0);
                        Self::draw_eq(s, &self.eq, area, n.playing);
                        if !moving {
                            self.eq_at = Some((p, area));
                        }
                    }
                }
                4 => {
                    let cell = |k: usize| r(p.x + 6.0 + k as f32 * 30.0, y + 2.0, 30.0, 30.0);
                    let b = cell(0);
                    if hover == Some(Hit::Start) {
                        s.rrect(b.inset(1.0), 8.0, HOVER);
                    }
                    for (dx, dy) in [(0.0, 0.0), (8.5, 0.0), (0.0, 8.5), (8.5, 8.5)] {
                        s.rrect(r(b.x + 7.0 + dx, b.y + 7.0 + dy, 7.5, 7.5), 1.2, BLUE);
                    }
                    hits.push((b, Hit::Start));
                    for (k, app) in a.apps.iter().enumerate() {
                        let b = cell(k + 1);
                        let on = app.wins.contains(&a.fg);
                        if hover == Some(Hit::App(k)) {
                            s.rrect(b.inset(1.0), 8.0, HOVER);
                        }
                        match a.icons.get(&app.icon, 32) {
                            Some(i) => s.img(&i, r(b.x + 5.0, b.y + 4.0, 20.0, 20.0), 1.0),
                            None => s.rrect(r(b.x + 6.0, b.y + 5.0, 18.0, 18.0), 5.0, HOVER),
                        }
                        if !app.wins.is_empty() {
                            let w = if on { 12.0 } else { 4.0 };
                            let c = if on { WHITE } else { DIM };
                            s.rrect(r(b.x + 15.0 - w / 2.0, b.y + 26.5, w, 2.5), 1.25, c);
                        }
                        hits.push((b, Hit::App(k)));
                    }
                }
                5 => {
                    ai::spark(s, p.x + 19.0, y + H / 2.0, 7.0);
                    s.text(g, &ai, r(p.x + 34.0, y, p.w - 34.0, H), bold, WHITE);
                    hits.push((p, Hit::Ai));
                }
                _ => {
                    s.text(g, "\u{E70E}", p, glyph(11.0), WHITE);
                    hits.push((p, Hit::Tray));
                }
            }
            s.unclip();
        }
        s.end();
        s.present(self.hwnd, self.mon.left, self.mon.bottom - s.h, 1.0);
        moving
    }
}
