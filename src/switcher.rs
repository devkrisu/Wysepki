//! Alt+Tab: karty z podglądem okien na żywo. Podglądy rysuje sam system (DWM), więc nic nie kosztują.

use crate::apps::{hw, Win};
use crate::preview::Thumb;
use crate::gfx::*;
use crate::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;

const CW: f32 = 222.0;
const CH: f32 = 176.0;
const PAD: f32 = 14.0;
const FOOT: f32 = 38.0;

pub struct Switcher {
    pub popup: Popup,
    all: Vec<Win>,
    shown: Vec<usize>,
    pub sel: usize,
    filter: String,
    thumbs: Vec<(isize, Thumb)>,
    cols: usize,
    /// Pierwsza karta to nie aktywne okno, więc pierwszy Tab ma na niej zostać.
    stay: bool,
}

pub enum Out {
    Stay,
    Close,
}

impl Switcher {
    pub fn new(g: &Gfx, bar: &Bar, all: Vec<Win>, fg: isize) -> windows::core::Result<Switcher> {
        let (mw, mh) = bar.size();
        let n = all.len().max(1);
        let max = (((mw - 80.0) / CW) as usize).clamp(1, 6);
        let cols = n.min(max).max(3);
        let rows = n.div_ceil(cols).min(((mh - 160.0) / CH) as usize).max(1);
        let (w, h) = (cols as f32 * CW + 2.0 * PAD, rows as f32 * CH + PAD + FOOT);
        let popup = Popup::new(g, bar, K_SWITCH, (mw - w) / 2.0, w, h, false)?;
        let mut thumbs = vec![];
        for w in all.iter().take(cols * rows) {
            if let Some(t) = Thumb::new(popup.hwnd, w.h) {
                thumbs.push((w.h, t));
            }
        }
        let stay = all.first().is_some_and(|w| w.h != fg);
        let shown = (0..all.len()).take(cols * rows).collect();
        Ok(Switcher { popup, all, shown, sel: 0, filter: String::new(), thumbs, cols, stay })
    }

    pub fn selected(&self) -> Option<isize> {
        self.shown.get(self.sel).map(|i| self.all[*i].h)
    }

    fn card(&self, k: usize) -> R {
        r(PAD + (k % self.cols) as f32 * CW, PAD + (k / self.cols) as f32 * CH, CW, CH)
    }

    pub fn at(&self, x: f32, y: f32) -> Option<usize> {
        (0..self.shown.len()).find(|k| self.card(*k).has(x, y))
    }

    fn refilter(&mut self) {
        let q = search::fold(&self.filter);
        let live: Vec<isize> = self.thumbs.iter().map(|t| t.0).collect();
        self.shown = (0..self.all.len())
            .filter(|i| {
                let w = &self.all[*i];
                live.contains(&w.h) && (search::fold(&w.title).contains(&q) || search::fold(&w.info.name).contains(&q))
            })
            .collect();
        self.sel = 0;
    }

    pub fn key(&mut self, vk: u16, back: bool) -> Out {
        let n = self.shown.len();
        let step = |s: usize, d: isize| if n == 0 { 0 } else { (s as isize + d).rem_euclid(n as isize) as usize };
        let stay = std::mem::take(&mut self.stay);
        match VIRTUAL_KEY(vk) {
            VK_TAB if stay && !back => {}
            VK_ESCAPE => return Out::Close,
            VK_TAB => self.sel = step(self.sel, if back { -1 } else { 1 }),
            VK_RIGHT => self.sel = step(self.sel, 1),
            VK_LEFT => self.sel = step(self.sel, -1),
            VK_DOWN => self.sel = (self.sel + self.cols).min(n.saturating_sub(1)),
            VK_UP => self.sel = self.sel.saturating_sub(self.cols),
            VK_BACK => {
                self.filter.pop();
                self.refilter();
            }
            VK_DELETE => {
                if let Some(h) = self.selected() {
                    // Odmowa oznacza okno administratora: zostaje na liście, bo dalej istnieje.
                    if unsafe { PostMessageW(hw(h), WM_CLOSE, WPARAM(0), LPARAM(0)) }.is_err() {
                        return Out::Stay;
                    }
                    self.all.retain(|w| w.h != h);
                    if let Some(p) = self.thumbs.iter().position(|t| t.0 == h) {
                        self.thumbs.remove(p);
                    }
                    let s = self.sel;
                    self.refilter();
                    self.sel = s.min(self.shown.len().saturating_sub(1));
                }
            }
            _ if (0x31..=0x39).contains(&vk) => {
                let k = (vk - 0x31) as usize;
                if k < n {
                    self.sel = k;
                }
            }
            _ if (0x41..=0x5A).contains(&vk) || (vk == VK_SPACE.0 && !self.filter.is_empty()) => {
                self.filter.push((vk as u8 as char).to_ascii_lowercase());
                self.refilter();
            }
            _ => {}
        }
        Out::Stay
    }

    pub fn draw(&mut self, g: &Gfx, icons: &images::Icons) {
        self.popup.begin();
        let s = &self.popup.surf;
        let k = self.popup.scale;
        for (n, i) in self.shown.iter().enumerate() {
            let w = &self.all[*i];
            let c = self.card(n);
            if n == self.sel {
                s.rrect(c.inset(3.0), 14.0, FILL);
                s.outline(c.inset(3.0), 14.0, 2.0, ICE);
            }
            let t = r(c.x + 11.0, c.y + 11.0, CW - 22.0, 112.0);
            s.rrect(t, 8.0, [0.0, 0.0, 0.0, 0.28]);
            let icon = icons.get(&w.info.icon, 32);
            if let Some(i) = &icon {
                s.img(i, r(t.x + t.w / 2.0 - 16.0, t.y + t.h / 2.0 - 16.0, 32.0, 32.0), 0.5);
                s.img(i, r(c.x + 13.0, c.bottom() - 43.0, 22.0, 22.0), 1.0);
            }
            let tx = r(c.x + 43.0, c.bottom() - 47.0, CW - 72.0, 17.0);
            s.text(g, &w.title, tx, font(12.5, 600), WHITE);
            s.text(g, &w.info.name, r(tx.x, tx.y + 16.0, tx.w, 15.0), font(11.0, 400), DIM);
            if n < 9 {
                s.text(g, &(n + 1).to_string(), r(c.right() - 30.0, tx.y, 18.0, 30.0), font(11.0, 600).al(Al::Center), FAINT);
            }
        }
        let fy = self.popup.h - FOOT;
        let hint = if self.filter.is_empty() { "Pisz, aby znaleźć okno".to_string() } else { self.filter.clone() };
        s.text(g, "\u{E721}", r(PAD + 6.0, fy, 18.0, FOOT - 4.0), glyph(12.0), DIM);
        let c = if self.filter.is_empty() { DIM } else { WHITE };
        s.text(g, &hint, r(PAD + 32.0, fy, 260.0, FOOT - 4.0), font(12.5, 500), c);
        if self.shown.is_empty() {
            s.text(g, "Brak pasujących okien", r(0.0, 0.0, self.popup.w, fy), font(14.0, 500).al(Al::Center), DIM);
        }
        let mut x = self.popup.w - PAD - 8.0;
        for (key, what) in [("Esc", "anuluj"), ("Del", "zamknij"), ("1-9", "skok"), ("Tab", "dalej")] {
            x = hint_key(s, g, x, fy + 6.0, key, what);
        }
        self.popup.end();
        self.popup.show_now();

        // Podglądy układamy po narysowaniu tła.
        for (h, t) in &self.thumbs {
            let place = self.shown.iter().position(|i| self.all[*i].h == *h).map(|n| self.card(n));
            t.place(place.map(|c| r(c.x + 11.0, c.y + 11.0, CW - 22.0, 112.0)), k);
        }
    }
}

/// Podpowiedź „[klawisz] opis" rysowana od prawej. Zwraca nowe x.
pub fn hint_key(s: &Surface, g: &Gfx, right: f32, y: f32, key: &str, what: &str) -> f32 {
    let (kf, wf) = (font(10.5, 600), font(11.5, 400));
    let (kw, ww) = (g.width(key, kf) + 12.0, g.width(what, wf));
    let x = right - ww - 1.0;
    s.text(g, what, r(x, y, ww + 2.0, 20.0), wf, DIM);
    let b = r(x - 6.0 - kw, y + 1.0, kw, 18.0);
    s.rrect(b, 5.0, HOVER);
    s.text(g, key, b, kf.al(Al::Center), WHITE);
    b.x - 14.0
}
