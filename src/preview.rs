//! Podgląd okien aplikacji po najechaniu na jej ikonę na pasku.

use crate::apps::hw;
use crate::gfx::*;
use crate::*;
use windows::Win32::Graphics::Dwm::*;

/// Miniatura okna na żywo. Rysuje ją system (DWM), my podajemy tylko miejsce.
pub struct Thumb(isize);

impl Drop for Thumb {
    fn drop(&mut self) {
        unsafe {
            let _ = DwmUnregisterThumbnail(self.0);
        }
    }
}

impl Thumb {
    pub fn new(dest: HWND, src: isize) -> Option<Thumb> {
        unsafe { DwmRegisterThumbnail(dest, hw(src)).ok().map(Thumb) }
    }

    /// Wpasowuje miniaturę w prostokąt (None = ukryj). `k` to skala monitora.
    pub fn place(&self, area: Option<R>, k: f32) {
        let mut p = DWM_THUMBNAIL_PROPERTIES {
            dwFlags: DWM_TNP_VISIBLE | DWM_TNP_RECTDESTINATION | DWM_TNP_OPACITY,
            fVisible: false.into(),
            opacity: 255,
            ..Default::default()
        };
        unsafe {
            if let (Some(a), Ok(z)) = (area, DwmQueryThumbnailSourceSize(self.0)) {
                if z.cx > 0 && z.cy > 0 {
                    let f = (a.w / z.cx as f32).min(a.h / z.cy as f32);
                    let (w, h) = (z.cx as f32 * f, z.cy as f32 * f);
                    let (x, y) = (a.x + (a.w - w) / 2.0, a.y + (a.h - h) / 2.0);
                    p.fVisible = true.into();
                    p.rcDestination = RECT {
                        left: (x * k) as i32,
                        top: (y * k) as i32,
                        right: ((x + w) * k) as i32,
                        bottom: ((y + h) * k) as i32,
                    };
                }
            }
            let _ = DwmUpdateThumbnailProperties(self.0, &p);
        }
    }
}

const PAD: f32 = 8.0;
const HEAD: f32 = 34.0;
pub const HT: f32 = 184.0;

pub enum Out {
    Open(isize),
    Close(isize),
}

pub struct Preview {
    /// Klucz aplikacji, której okna pokazujemy.
    pub key: String,
    icon: String,
    pub wins: Vec<isize>,
    titles: Vec<String>,
    thumbs: Vec<Option<Thumb>>,
    /// Ile okien nie zmieściło się na ekranie.
    pub more: usize,
    cw: f32,
}

/// (szerokość karty, ile kart) dla `n` okien na monitorze szerokości `mw`.
fn plan(n: usize, mw: f32) -> (f32, usize) {
    let room = mw - 60.0;
    let cw = (room / n.max(1) as f32).clamp(150.0, 236.0);
    (cw, n.min((room / cw) as usize).max(1))
}

pub fn width(n: usize, mw: f32) -> f32 {
    let (cw, shown) = plan(n, mw);
    shown as f32 * cw + 2.0 * PAD
}

impl Preview {
    pub fn new(app: &apps::App, dest: HWND, mw: f32) -> Preview {
        let (cw, shown) = plan(app.cards.len(), mw);
        let wins: Vec<isize> = app.cards.iter().copied().take(shown).collect();
        Preview {
            key: app.key.clone(),
            icon: app.icon.clone(),
            titles: wins.iter().map(|h| apps::title(hw(*h))).collect(),
            thumbs: wins.iter().map(|h| Thumb::new(dest, *h)).collect(),
            more: app.cards.len() - shown,
            wins,
            cw,
        }
    }

    fn card(&self, k: usize) -> R {
        r(PAD + k as f32 * self.cw, PAD, self.cw, HT - 2.0 * PAD)
    }

    fn cross(&self, k: usize) -> R {
        let c = self.card(k);
        r(c.right() - 32.0, c.y + 5.0, 26.0, 26.0)
    }

    fn at(&self, x: f32, y: f32) -> Option<usize> {
        (0..self.wins.len()).find(|k| self.card(*k).has(x, y))
    }

    pub fn click(&self, x: f32, y: f32, middle: bool) -> Option<Out> {
        let k = self.at(x, y)?;
        let h = self.wins[k];
        Some(if middle || self.cross(k).has(x, y) { Out::Close(h) } else { Out::Open(h) })
    }

    /// Co jest pod kursorem – żeby odrysowywać tylko przy zmianie.
    pub fn hot(&self, m: Option<(f32, f32)>) -> Option<(usize, bool)> {
        let (x, y) = m?;
        self.at(x, y).map(|k| (k, self.cross(k).has(x, y)))
    }

    pub fn draw(&mut self, p: &mut Popup, g: &Gfx, icons: &images::Icons, fg: isize) {
        for (t, h) in self.titles.iter_mut().zip(&self.wins) {
            *t = apps::title(hw(*h));
        }
        let hot = self.hot(p.mouse);
        let icon = icons.get(&self.icon, 32);
        p.begin();
        let s = &p.surf;
        for (k, h) in self.wins.iter().enumerate() {
            let c = self.card(k);
            let on = hot.is_some_and(|x| x.0 == k);
            if on {
                s.rrect(c, 13.0, HOVER);
            } else if *h == fg && self.wins.len() > 1 {
                s.rrect(c, 13.0, FILL);
            }
            if let Some(i) = &icon {
                s.img(i, r(c.x + 9.0, c.y + 9.0, 18.0, 18.0), 1.0);
            }
            let room = c.w - 42.0 - if on { 32.0 } else { 0.0 };
            s.text(g, &self.titles[k], r(c.x + 34.0, c.y, room, HEAD + 2.0), font(12.0, 500), WHITE);
            if on {
                let x = self.cross(k);
                let red = hot.is_some_and(|x| x.1);
                s.rrect(x, 8.0, if red { [0.86, 0.26, 0.24, 1.0] } else { FILL });
                s.text(g, "\u{E8BB}", x, glyph(10.0), WHITE);
            }
            let a = self.shot(k);
            s.rrect(a, 8.0, [0.0, 0.0, 0.0, 0.26]);
            if let Some(i) = &icon {
                // Widać ją tylko, gdy system nie ma podglądu (np. okno od startu zminimalizowane).
                s.img(i, r(a.x + a.w / 2.0 - 16.0, a.y + a.h / 2.0 - 16.0, 32.0, 32.0), 0.5);
            }
        }
        if self.more > 0 {
            let t = format!("+{}", self.more);
            s.text(g, &t, r(p.w - 40.0, p.h - 22.0, 32.0, 18.0), font(11.0, 600).al(Al::Right), DIM);
        }
        p.end();
        p.show_now();
        for (k, t) in self.thumbs.iter().enumerate() {
            if let Some(t) = t {
                t.place(Some(self.shot(k)), p.scale);
            }
        }
    }

    fn shot(&self, k: usize) -> R {
        let c = self.card(k);
        r(c.x + 8.0, c.y + HEAD + 2.0, c.w - 16.0, c.h - HEAD - 10.0)
    }
}

#[cfg(test)]
mod tests {
    use super::plan;

    #[test]
    fn karty_mieszcza_sie_na_ekranie() {
        assert_eq!(plan(1, 1920.0), (236.0, 1));
        for n in 1..60 {
            for mw in [800.0, 1280.0, 1920.0, 3840.0] {
                let (cw, k) = plan(n, mw);
                assert!(k >= 1 && k <= n && k as f32 * cw <= mw - 60.0 + 0.5, "{n} {mw}");
            }
        }
    }
}
