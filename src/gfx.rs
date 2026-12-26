//! Rysowanie: programowy Direct2D na bitmapie w pamięci + okna warstwowe.
//! Nie tworzymy urządzenia Direct3D, więc sterownik GPU nie ładuje się do procesu.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use windows::core::*;
use windows::Foundation::Numerics::Matrix3x2;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::WindowsAndMessaging::*;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct R {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

pub const fn r(x: f32, y: f32, w: f32, h: f32) -> R {
    R { x, y, w, h }
}

impl R {
    pub fn has(&self, px: f32, py: f32) -> bool {
        px >= self.x && px < self.x + self.w && py >= self.y && py < self.y + self.h
    }
    pub fn inset(&self, d: f32) -> R {
        r(self.x + d, self.y + d, self.w - 2.0 * d, self.h - 2.0 * d)
    }
    pub fn right(&self) -> f32 {
        self.x + self.w
    }
    pub fn bottom(&self) -> f32 {
        self.y + self.h
    }
    fn d2d(&self) -> D2D_RECT_F {
        D2D_RECT_F { left: self.x, top: self.y, right: self.x + self.w, bottom: self.y + self.h }
    }
}

pub type C = [f32; 4];
pub const WHITE: C = [1.0, 1.0, 1.0, 0.96];
pub const DIM: C = [1.0, 1.0, 1.0, 0.58];
pub const FAINT: C = [1.0, 1.0, 1.0, 0.34];
pub const FILL: C = [1.0, 1.0, 1.0, 0.075];
pub const HOVER: C = [1.0, 1.0, 1.0, 0.14];
pub const BLUE: C = [0.33, 0.69, 0.95, 1.0];
pub const ICE: C = [0.68, 0.86, 0.98, 1.0];
pub const PURPLE: C = [0.68, 0.55, 0.95, 1.0];
pub const ORANGE: C = [0.88, 0.50, 0.35, 1.0];
pub const AMBER: C = [0.95, 0.65, 0.22, 1.0];

/// Obraz w pamięci: BGRA z przemnożoną alfą.
#[derive(Clone)]
pub struct Img {
    pub id: u64,
    pub w: u32,
    pub h: u32,
    pub px: Arc<Vec<u8>>,
}

impl Img {
    pub fn new(w: u32, h: u32, px: Vec<u8>) -> Img {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Img { id: NEXT.fetch_add(1, Ordering::Relaxed), w, h, px: Arc::new(px) }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum Al {
    Left,
    Center,
    Right,
}

#[derive(Clone, Copy)]
pub struct Font {
    pub size: f32,
    pub weight: i32,
    pub al: Al,
    pub icon: bool,
}

pub const fn font(size: f32, weight: i32) -> Font {
    Font { size, weight, al: Al::Left, icon: false }
}
pub const fn glyph(size: f32) -> Font {
    Font { size, weight: 400, al: Al::Center, icon: true }
}
impl Font {
    pub const fn al(mut self, al: Al) -> Font {
        self.al = al;
        self
    }
}

pub struct Gfx {
    d2d: ID2D1Factory,
    dw: IDWriteFactory,
    fonts: RefCell<HashMap<(u32, i32, Al, bool), IDWriteTextFormat>>,
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

impl Gfx {
    pub fn new() -> Result<Gfx> {
        unsafe {
            Ok(Gfx {
                d2d: D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?,
                dw: DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?,
                fonts: Default::default(),
            })
        }
    }

    fn format(&self, f: Font) -> Result<IDWriteTextFormat> {
        let key = ((f.size * 10.0) as u32, f.weight, f.al, f.icon);
        if let Some(t) = self.fonts.borrow().get(&key) {
            return Ok(t.clone());
        }
        unsafe {
            let fam = if f.icon { w!("Segoe Fluent Icons") } else { w!("Segoe UI Variable Text") };
            let t = self.dw.CreateTextFormat(
                fam,
                None,
                DWRITE_FONT_WEIGHT(f.weight),
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                f.size,
                w!("pl-pl"),
            )?;
            t.SetTextAlignment(match f.al {
                Al::Left => DWRITE_TEXT_ALIGNMENT_LEADING,
                Al::Center => DWRITE_TEXT_ALIGNMENT_CENTER,
                Al::Right => DWRITE_TEXT_ALIGNMENT_TRAILING,
            })?;
            t.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
            t.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
            if !f.icon {
                let sign = self.dw.CreateEllipsisTrimmingSign(&t)?;
                let tr = DWRITE_TRIMMING {
                    granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
                    ..Default::default()
                };
                t.SetTrimming(&tr, &sign)?;
            }
            self.fonts.borrow_mut().insert(key, t.clone());
            Ok(t)
        }
    }

    /// Szerokość tekstu w jednostkach niezależnych od DPI.
    pub fn width(&self, s: &str, f: Font) -> f32 {
        let run = || -> Result<f32> {
            unsafe {
                let l = self.dw.CreateTextLayout(&wide(s), &self.format(f.al(Al::Left))?, 4000.0, 100.0)?;
                let mut m = DWRITE_TEXT_METRICS::default();
                l.GetMetrics(&mut m)?;
                Ok(m.widthIncludingTrailingWhitespace.ceil())
            }
        };
        run().unwrap_or(0.0)
    }
}

/// Bitmapa, na której rysujemy, i którą wysyłamy do okna warstwowego.
pub struct Surface {
    dc: HDC,
    bmp: HBITMAP,
    old: HGDIOBJ,
    pub w: i32,
    pub h: i32,
    pub scale: f32,
    rt: ID2D1DCRenderTarget,
    brush: ID2D1SolidColorBrush,
    round: ID2D1StrokeStyle,
    wall: Option<(u64, ID2D1BitmapBrush, f32, f32)>,
    cache: RefCell<HashMap<u64, ID2D1Bitmap>>,
}

impl Drop for Surface {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.old);
            let _ = DeleteObject(self.bmp);
            let _ = DeleteDC(self.dc);
        }
    }
}

impl Surface {
    /// Wymiary w pikselach fizycznych.
    pub fn new(g: &Gfx, w: i32, h: i32, scale: f32) -> Result<Surface> {
        unsafe {
            let dc = CreateCompatibleDC(None);
            let bi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    biHeight: -h,
                    biPlanes: 1,
                    biBitCount: 32,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits = std::ptr::null_mut();
            let bmp = CreateDIBSection(dc, &bi, DIB_RGB_COLORS, &mut bits, None, 0)?;
            let old = SelectObject(dc, bmp);
            let rt = g.d2d.CreateDCRenderTarget(&D2D1_RENDER_TARGET_PROPERTIES {
                r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE,
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: 96.0,
                dpiY: 96.0,
                ..Default::default()
            })?;
            rt.BindDC(dc, &RECT { left: 0, top: 0, right: w, bottom: h })?;
            rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            let brush = rt.CreateSolidColorBrush(&D2D1_COLOR_F { r: 1.0, g: 1.0, b: 1.0, a: 1.0 }, None)?;
            let round = g.d2d.CreateStrokeStyle(
                &D2D1_STROKE_STYLE_PROPERTIES {
                    startCap: D2D1_CAP_STYLE_ROUND,
                    endCap: D2D1_CAP_STYLE_ROUND,
                    lineJoin: D2D1_LINE_JOIN_ROUND,
                    miterLimit: 1.0,
                    ..Default::default()
                },
                None,
            )?;
            Ok(Surface { dc, bmp, old, w, h, scale, rt, brush, round, wall: None, cache: Default::default() })
        }
    }

    pub fn begin(&self) {
        unsafe {
            self.rt.BeginDraw();
            self.rt.SetTransform(&Matrix3x2 { M11: self.scale, M22: self.scale, ..Default::default() });
            self.rt.Clear(None);
        }
    }

    pub fn end(&self) {
        unsafe {
            let _ = self.rt.EndDraw(None, None);
        }
    }

    fn color(&self, c: C) -> &ID2D1SolidColorBrush {
        unsafe { self.brush.SetColor(&D2D1_COLOR_F { r: c[0], g: c[1], b: c[2], a: c[3] }) };
        &self.brush
    }

    pub fn rrect(&self, a: R, rad: f32, c: C) {
        let rr = D2D1_ROUNDED_RECT { rect: a.d2d(), radiusX: rad, radiusY: rad };
        unsafe { self.rt.FillRoundedRectangle(&rr, self.color(c)) };
    }

    pub fn outline(&self, a: R, rad: f32, width: f32, c: C) {
        let a = a.inset(width / 2.0);
        let rr = D2D1_ROUNDED_RECT { rect: a.d2d(), radiusX: rad - width / 2.0, radiusY: rad - width / 2.0 };
        unsafe { self.rt.DrawRoundedRectangle(&rr, self.color(c), width, None) };
    }

    pub fn line(&self, a: (f32, f32), b: (f32, f32), width: f32, c: C) {
        unsafe {
            self.rt.DrawLine(
                D2D_POINT_2F { x: a.0, y: a.1 },
                D2D_POINT_2F { x: b.0, y: b.1 },
                self.color(c),
                width,
                &self.round,
            )
        };
    }

    /// Pierścień postępu (0..1), zaczyna się na godzinie dwunastej.
    pub fn ring(&self, cx: f32, cy: f32, rad: f32, width: f32, part: f32, c: C) {
        let steps = ((rad * 6.3 * part) / 2.0).ceil().max(1.0) as i32;
        let at = |i: i32| {
            let a = part * std::f32::consts::TAU * i as f32 / steps as f32;
            (cx + rad * a.sin(), cy - rad * a.cos())
        };
        if part <= 0.0 {
            return;
        }
        for i in 0..steps {
            self.line(at(i), at(i + 1), width, c);
        }
    }

    /// Pełny okrąg (tło pierścienia) – jednym pociągnięciem, żeby alfa się nie sumowała.
    pub fn circle(&self, cx: f32, cy: f32, rad: f32, width: f32, c: C) {
        let e = D2D1_ELLIPSE { point: D2D_POINT_2F { x: cx, y: cy }, radiusX: rad, radiusY: rad };
        unsafe { self.rt.DrawEllipse(&e, self.color(c), width, None) };
    }

    pub fn clip(&self, a: R) {
        unsafe { self.rt.PushAxisAlignedClip(&a.d2d(), D2D1_ANTIALIAS_MODE_ALIASED) };
    }

    pub fn unclip(&self) {
        unsafe { self.rt.PopAxisAlignedClip() };
    }

    pub fn dot(&self, cx: f32, cy: f32, rad: f32, c: C) {
        self.rrect(r(cx - rad, cy - rad, rad * 2.0, rad * 2.0), rad, c);
    }

    pub fn text(&self, g: &Gfx, s: &str, a: R, f: Font, c: C) {
        if let Ok(fmt) = g.format(f) {
            unsafe {
                self.rt.DrawText(
                    &wide(s),
                    &fmt,
                    &a.d2d(),
                    self.color(c),
                    D2D1_DRAW_TEXT_OPTIONS_CLIP | D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT,
                    DWRITE_MEASURING_MODE_NATURAL,
                )
            };
        }
    }

    fn upload(&self, i: &Img) -> Result<ID2D1Bitmap> {
        unsafe {
            self.rt.CreateBitmap(
                D2D_SIZE_U { width: i.w, height: i.h },
                Some(i.px.as_ptr() as *const _),
                i.w * 4,
                &D2D1_BITMAP_PROPERTIES {
                    pixelFormat: D2D1_PIXEL_FORMAT {
                        format: DXGI_FORMAT_B8G8R8A8_UNORM,
                        alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                    },
                    dpiX: 96.0,
                    dpiY: 96.0,
                },
            )
        }
    }

    pub fn img(&self, i: &Img, a: R, opacity: f32) {
        let mut cache = self.cache.borrow_mut();
        if cache.len() > 48 {
            cache.clear();
        }
        if !cache.contains_key(&i.id) {
            match self.upload(i) {
                Ok(b) => cache.insert(i.id, b),
                Err(_) => return,
            };
        }
        unsafe {
            self.rt.DrawBitmap(&cache[&i.id], Some(&a.d2d()), opacity, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, None)
        };
    }

    /// Ustawia rozmytą tapetę, z której „szkło" bierze kolory.
    pub fn set_wall(&mut self, i: &Img) {
        if self.wall.as_ref().map(|w| w.0) == Some(i.id) {
            return;
        }
        if let Ok(b) = self.upload(i) {
            unsafe {
                let p = D2D1_BITMAP_BRUSH_PROPERTIES {
                    extendModeX: D2D1_EXTEND_MODE_CLAMP,
                    extendModeY: D2D1_EXTEND_MODE_CLAMP,
                    interpolationMode: D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                };
                if let Ok(br) = self.rt.CreateBitmapBrush(&b, Some(&p), None) {
                    self.wall = Some((i.id, br, i.w as f32, i.h as f32));
                }
            }
        }
    }

    /// Przyciemnione szkło w kolorach tapety. `org` to położenie okna na monitorze, `mon` to rozmiar monitora.
    pub fn glass(&self, a: R, rad: f32, org: (f32, f32), mon: (f32, f32), dark: f32) {
        if let Some((_, br, iw, ih)) = &self.wall {
            unsafe {
                br.SetTransform(&Matrix3x2 {
                    M11: mon.0 / iw,
                    M22: mon.1 / ih,
                    M31: -org.0,
                    M32: -org.1,
                    ..Default::default()
                });
                let rr = D2D1_ROUNDED_RECT { rect: a.d2d(), radiusX: rad, radiusY: rad };
                self.rt.FillRoundedRectangle(&rr, br);
            }
            self.rrect(a, rad, [0.05, 0.05, 0.065, dark]);
        } else {
            self.rrect(a, rad, [0.09, 0.09, 0.11, 0.95]);
        }
        self.outline(a, rad, 1.0, [1.0, 1.0, 1.0, 0.07]);
    }

    /// Rysowanie tylko wycinka – reszta bitmapy zostaje bez zmian.
    pub fn begin_part(&self, a: R) {
        unsafe {
            self.rt.BeginDraw();
            self.rt.SetTransform(&Matrix3x2 { M11: self.scale, M22: self.scale, ..Default::default() });
            self.clip(a);
            self.rt.Clear(None);
        }
    }

    pub fn end_part(&self, hwnd: HWND, a: R) {
        self.unclip();
        self.end();
        let k = self.scale;
        let dirty = RECT {
            left: (a.x * k).floor() as i32,
            top: (a.y * k).floor() as i32,
            right: ((a.right() * k).ceil() as i32).min(self.w),
            bottom: ((a.bottom() * k).ceil() as i32).min(self.h),
        };
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        let (size, zero) = (SIZE { cx: self.w, cy: self.h }, POINT { x: 0, y: 0 });
        let info = UPDATELAYEREDWINDOWINFO {
            cbSize: std::mem::size_of::<UPDATELAYEREDWINDOWINFO>() as u32,
            psize: &size,
            hdcSrc: self.dc,
            pptSrc: &zero,
            pblend: &blend,
            dwFlags: ULW_ALPHA,
            prcDirty: &dirty,
            ..Default::default()
        };
        unsafe {
            let _ = UpdateLayeredWindowIndirect(hwnd, &info);
        }
    }

    pub fn present(&self, hwnd: HWND, x: i32, y: i32, alpha: f32) {
        unsafe {
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: (alpha.clamp(0.0, 1.0) * 255.0) as u8,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            let _ = UpdateLayeredWindow(
                hwnd,
                None,
                Some(&POINT { x, y }),
                Some(&SIZE { cx: self.w, cy: self.h }),
                self.dc,
                Some(&POINT { x: 0, y: 0 }),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            );
        }
    }
}
