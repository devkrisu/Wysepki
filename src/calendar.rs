//! Okno zegara: godzina, miesiąc i polskie święta (liczone na miejscu, bez internetu).

use crate::gfx::*;
use crate::*;

pub const W: f32 = 344.0;
pub const HT: f32 = 490.0;

const MONTHS: [&str; 12] = [
    "Styczeń", "Luty", "Marzec", "Kwiecień", "Maj", "Czerwiec", "Lipiec", "Sierpień", "Wrzesień", "Październik",
    "Listopad", "Grudzień",
];
const MONTHS_OF: [&str; 12] = [
    "stycznia", "lutego", "marca", "kwietnia", "maja", "czerwca", "lipca", "sierpnia", "września", "października",
    "listopada", "grudnia",
];
const WEEK: [&str; 7] = ["poniedziałek", "wtorek", "środa", "czwartek", "piątek", "sobota", "niedziela"];
const RED: C = [0.98, 0.55, 0.52, 1.0];

/// Data → numer dnia od 1.01.1970.
pub fn day_no(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    era * 146097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719468
}

/// Numer dnia → (rok, miesiąc, dzień).
pub fn date(n: i64) -> (i64, i64, i64) {
    let z = n + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + (m <= 2) as i64, m, doy - (153 * mp + 2) / 5 + 1)
}

/// 0 = poniedziałek.
pub fn weekday(n: i64) -> usize {
    (n + 3).rem_euclid(7) as usize
}

fn easter(y: i64) -> i64 {
    let (a, b, c) = (y % 19, y / 100, y % 100);
    let h = (19 * a + b - b / 4 - (b - (b + 8) / 25 + 1) / 3 + 15) % 30;
    let l = (32 + 2 * (b % 4) + 2 * (c / 4) - h - c % 4) % 7;
    let m = (a + 11 * h + 22 * l) / 451;
    let t = h + l - 7 * m + 114;
    day_no(y, t / 31, t % 31 + 1)
}

/// Dni ustawowo wolne w Polsce.
pub fn holiday(n: i64) -> Option<&'static str> {
    let (y, m, d) = date(n);
    match n - easter(y) {
        0 => return Some("Wielkanoc"),
        1 => return Some("Poniedziałek Wielkanocny"),
        49 => return Some("Zielone Świątki"),
        60 => return Some("Boże Ciało"),
        _ => {}
    }
    Some(match (m, d) {
        (1, 1) => "Nowy Rok",
        (1, 6) => "Trzech Króli",
        (5, 1) => "Święto Pracy",
        (5, 3) => "Święto Konstytucji 3 Maja",
        (8, 15) => "Wniebowzięcie NMP, Święto Wojska Polskiego",
        (11, 1) => "Wszystkich Świętych",
        (11, 11) => "Święto Niepodległości",
        (12, 24) if y >= 2025 => "Wigilia Bożego Narodzenia",
        (12, 25) => "Boże Narodzenie, pierwszy dzień",
        (12, 26) => "Boże Narodzenie, drugi dzień",
        _ => return None,
    })
}

fn today() -> i64 {
    let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
    day_no(t.wYear as i64, t.wMonth as i64, t.wDay as i64)
}

fn relative(d: i64) -> String {
    match d {
        0 => "dzisiaj".into(),
        1 => "jutro".into(),
        -1 => "wczoraj".into(),
        2.. => format!("za {d} dni"),
        _ => format!("{} dni temu", -d),
    }
}

#[derive(Clone, Copy, PartialEq)]
pub enum Hit {
    Prev,
    Next,
    Now,
    Day(i64),
    Notify,
    Settings,
}

pub struct Cal {
    /// Miesiące od roku zero, żeby przewijanie było zwykłym dodawaniem.
    month: i64,
    sel: i64,
    hits: Vec<(R, Hit)>,
}

impl Cal {
    pub fn new() -> Cal {
        let mut c = Cal { month: 0, sel: 0, hits: vec![] };
        c.go(today());
        c
    }

    fn go(&mut self, day: i64) {
        let (y, m, _) = date(day);
        self.month = y * 12 + m - 1;
        self.sel = day;
    }

    pub fn scroll(&mut self, by: i64) {
        self.month = (self.month + by).clamp(1900 * 12, 2199 * 12 + 11);
    }

    pub fn hit(&self, x: f32, y: f32) -> Option<Hit> {
        self.hits.iter().rev().find(|(a, _)| a.has(x, y)).map(|h| h.1)
    }

    /// Obsługuje klik. Zwraca przycisk, który musi wykonać program.
    pub fn click(&mut self, x: f32, y: f32) -> Option<Hit> {
        match self.hit(x, y)? {
            Hit::Prev => self.scroll(-1),
            Hit::Next => self.scroll(1),
            Hit::Now => self.go(today()),
            Hit::Day(d) => self.go(d),
            h => return Some(h),
        }
        None
    }

    pub fn key(&mut self, vk: VIRTUAL_KEY) {
        match vk {
            VK_LEFT => self.go(self.sel - 1),
            VK_RIGHT => self.go(self.sel + 1),
            VK_UP => self.go(self.sel - 7),
            VK_DOWN => self.go(self.sel + 7),
            VK_PRIOR => self.scroll(-1),
            VK_NEXT => self.scroll(1),
            VK_HOME => self.go(today()),
            _ => {}
        }
    }

    pub fn draw(&mut self, p: &Popup, g: &Gfx) {
        let now = today();
        let hover = p.mouse.and_then(|(x, y)| self.hit(x, y));
        self.hits.clear();
        p.begin();
        let s = &p.surf;
        let (_, time) = sys::clock();
        let (y, m, d) = date(now);
        s.text(g, &time, r(20.0, 12.0, 200.0, 54.0), font(42.0, 600), WHITE);
        let long = format!("{}, {} {} {}", WEEK[weekday(now)], d, MONTHS_OF[m as usize - 1], y);
        s.text(g, &long, r(21.0, 66.0, W - 40.0, 20.0), font(13.5, 500), DIM);
        s.rrect(r(16.0, 98.0, W - 32.0, 1.0), 0.5, [1.0, 1.0, 1.0, 0.09]);

        // Nagłówek miesiąca
        let (cy, cm) = (self.month.div_euclid(12), self.month.rem_euclid(12) + 1);
        let name = format!("{} {}", MONTHS[cm as usize - 1], cy);
        let nf = font(15.0, 600);
        let title = r(14.0, 108.0, g.width(&name, nf) + 14.0, 30.0);
        if hover == Some(Hit::Now) {
            s.rrect(title, 9.0, FILL);
        }
        s.text(g, &name, r(21.0, 108.0, title.w, 30.0), nf, WHITE);
        self.hits.push((title, Hit::Now));
        for (k, (gl, h)) in [("\u{E70E}", Hit::Prev), ("\u{E70D}", Hit::Next)].into_iter().enumerate() {
            let b = r(W - 84.0 + k as f32 * 34.0, 108.0, 30.0, 30.0);
            if hover == Some(h) {
                s.rrect(b, 9.0, HOVER);
            }
            s.text(g, gl, b, glyph(12.0), WHITE);
            self.hits.push((b, h));
        }

        // Siatka dni, tydzień od poniedziałku
        let cw = (W - 32.0) / 7.0;
        for (i, n) in ["pn", "wt", "śr", "cz", "pt", "sb", "nd"].iter().enumerate() {
            let c = if i == 6 { [RED[0], RED[1], RED[2], 0.75] } else { FAINT };
            s.text(g, n, r(16.0 + i as f32 * cw, 144.0, cw, 18.0), font(11.0, 600).al(Al::Center), c);
        }
        let first = day_no(cy, cm, 1);
        let start = first - weekday(first) as i64;
        // Z położenia myszy, a nie z poprzedniego rysunku, bo ten mógł pokazywać inny miesiąc.
        let over = p.mouse.filter(|(x, y)| r(16.0, 166.0, cw * 7.0, 216.0).has(*x, *y)).map(|(x, y)| {
            start + ((x - 16.0) / cw).min(6.0) as i64 + 7 * ((y - 166.0) / 36.0) as i64
        });
        for i in 0..42 {
            let n = start + i;
            let (_, dm, dd) = date(n);
            let cell = r(16.0 + (i % 7) as f32 * cw, 166.0 + (i / 7) as f32 * 36.0, cw, 36.0);
            let b = r(cell.x + cw / 2.0 - 16.0, cell.y + 2.0, 32.0, 32.0);
            let inside = dm == cm;
            let free = i % 7 == 6 || holiday(n).is_some();
            if n == now {
                s.rrect(b, 16.0, BLUE);
            } else if n == self.sel {
                s.outline(b, 16.0, 1.6, ICE);
            } else if over == Some(n) {
                s.rrect(b, 16.0, HOVER);
            }
            let mut c = if n == now { [0.04, 0.07, 0.11, 1.0] } else if free { RED } else { WHITE };
            if !inside && n != now {
                c[3] = 0.30;
            }
            let f = font(13.0, if n == now { 700 } else { 500 }).al(Al::Center);
            s.text(g, &dd.to_string(), b, f, c);
            self.hits.push((cell, Hit::Day(n)));
        }

        // Opis dnia pod kursorem albo wybranego
        let n = over.unwrap_or(self.sel);
        let (iy, im, id) = date(n);
        let card = r(16.0, 388.0, W - 32.0, 46.0);
        s.rrect(card, 12.0, [1.0, 1.0, 1.0, 0.05]);
        let head = format!("{}, {} {}", WEEK[weekday(n)], id, MONTHS_OF[im as usize - 1]);
        s.text(g, &head, r(28.0, 392.0, 210.0, 20.0), font(12.5, 600), WHITE);
        s.text(g, &relative(n - now), r(card.right() - 122.0, 392.0, 110.0, 20.0), font(11.5, 500).al(Al::Right), DIM);
        let (note, c) = match holiday(n) {
            Some(h) => (h.to_string(), RED),
            None => (format!("{}. dzień roku", n - day_no(iy, 1, 1) + 1), DIM),
        };
        s.text(g, &note, r(28.0, 411.0, card.w - 24.0, 18.0), font(11.5, 400), c);

        let bw = (W - 40.0) / 2.0;
        for (k, (gl, t, h)) in
            [("\u{EA8F}", "Powiadomienia", Hit::Notify), ("\u{E713}", "Data i godzina", Hit::Settings)].into_iter().enumerate()
        {
            let b = r(16.0 + k as f32 * (bw + 8.0), 442.0, bw, 34.0);
            s.rrect(b, 10.0, if hover == Some(h) { HOVER } else { FILL });
            s.text(g, gl, r(b.x + 8.0, b.y, 24.0, b.h), glyph(13.0), DIM);
            s.text(g, t, r(b.x + 36.0, b.y, b.w - 40.0, b.h), font(12.5, 500), WHITE);
            self.hits.push((b, h));
        }
        p.end();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn daty_tam_i_z_powrotem() {
        assert_eq!(day_no(1970, 1, 1), 0);
        assert_eq!(weekday(day_no(2026, 12, 24)), 3); // czwartek
        assert_eq!(weekday(day_no(2024, 2, 29)), 3);
        for n in (-30_000..90_000).step_by(17) {
            let (y, m, d) = date(n);
            assert_eq!(day_no(y, m, d), n);
        }
    }

    #[test]
    fn swieta() {
        for (y, m, d) in [(2024, 3, 31), (2025, 4, 20), (2026, 4, 5), (2027, 3, 28), (2038, 4, 25)] {
            assert_eq!(holiday(day_no(y, m, d)), Some("Wielkanoc"), "{y}");
        }
        assert_eq!(holiday(day_no(2026, 6, 4)), Some("Boże Ciało"));
        assert_eq!(holiday(day_no(2026, 5, 24)), Some("Zielone Świątki"));
        assert_eq!(holiday(day_no(2024, 12, 24)), None);
        assert!(holiday(day_no(2026, 12, 24)).is_some());
        assert_eq!(holiday(day_no(2026, 12, 23)), None);
    }

    #[test]
    fn odleglosci() {
        assert_eq!(relative(1), "jutro");
        assert_eq!(relative(7), "za 7 dni");
        assert_eq!(relative(-3), "3 dni temu");
    }
}
