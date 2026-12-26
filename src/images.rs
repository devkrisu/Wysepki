//! Wczytywanie obrazów: okładki, rozmyta tapeta i ikony aplikacji.

use crate::gfx::Img;
use crate::*;
use std::collections::HashMap;
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Mutex};
use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::System::Com::*;
use windows::Win32::UI::Shell::*;

fn factory() -> Result<IWICImagingFactory> {
    unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER) }
}

/// Skaluje „na wypełnienie" i przycina do w×h.
fn cover_fit(f: &IWICImagingFactory, src: &IWICBitmapSource, w: u32, h: u32) -> Result<Img> {
    unsafe {
        let (mut sw, mut sh) = (0, 0);
        src.GetSize(&mut sw, &mut sh)?;
        let k = (w as f32 / sw as f32).max(h as f32 / sh as f32);
        let (tw, th) = (((sw as f32 * k).round() as u32).max(w), ((sh as f32 * k).round() as u32).max(h));
        let sc = f.CreateBitmapScaler()?;
        sc.Initialize(src, tw, th, WICBitmapInterpolationModeFant)?;
        let cv = f.CreateFormatConverter()?;
        cv.Initialize(
            &sc,
            &GUID_WICPixelFormat32bppPBGRA,
            WICBitmapDitherTypeNone,
            None,
            0.0,
            WICBitmapPaletteTypeCustom,
        )?;
        let rc = WICRect { X: ((tw - w) / 2) as i32, Y: ((th - h) / 2) as i32, Width: w as i32, Height: h as i32 };
        let mut px = vec![0u8; (w * h * 4) as usize];
        cv.CopyPixels(&rc, w * 4, &mut px)?;
        Ok(Img::new(w, h, px))
    }
}

pub fn decode(data: &[u8], w: u32, h: u32) -> Result<Img> {
    unsafe {
        let f = factory()?;
        let st = f.CreateStream()?;
        st.InitializeFromMemory(data)?;
        let d = f.CreateDecoderFromStream(&st, std::ptr::null(), WICDecodeMetadataCacheOnDemand)?;
        cover_fit(&f, &d.GetFrame(0)?.cast()?, w, h)
    }
}

/// Zaokrągla rogi obrazka (promień w pikselach obrazka).
pub fn round(i: &mut Img, rad: f32) {
    let (w, h) = (i.w as f32, i.h as f32);
    let mut px = (*i.px).clone();
    for y in 0..i.h {
        for x in 0..i.w {
            let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
            let dx = (rad - fx).max(fx - (w - rad)).max(0.0);
            let dy = (rad - fy).max(fy - (h - rad)).max(0.0);
            let a = (rad - (dx * dx + dy * dy).sqrt() + 0.5).clamp(0.0, 1.0);
            if a < 1.0 {
                let o = ((y * i.w + x) * 4) as usize;
                for c in &mut px[o..o + 4] {
                    *c = (*c as f32 * a) as u8;
                }
            }
        }
    }
    *i = Img::new(i.w, i.h, px);
}

fn blur(px: &mut [u8], w: usize, h: usize, rad: usize) {
    let mut line = |n: usize, at: &dyn Fn(usize) -> usize| {
        let src: Vec<[u32; 3]> = (0..n).map(|i| [0, 1, 2].map(|c| px[at(i) + c] as u32)).collect();
        for i in 0..n {
            let mut s = [0u32; 3];
            for d in 0..=2 * rad {
                let j = (i + d).saturating_sub(rad).min(n - 1);
                for c in 0..3 {
                    s[c] += src[j][c];
                }
            }
            for c in 0..3 {
                px[at(i) + c] = (s[c] / (2 * rad as u32 + 1)) as u8;
            }
        }
    };
    for _ in 0..3 {
        for y in 0..h {
            line(w, &|x| (y * w + x) * 4);
        }
        for x in 0..w {
            line(h, &|y| (y * w + x) * 4);
        }
    }
}

/// Mała, mocno rozmyta kopia tapety danego monitora (ok. 58 KB zamiast całego obrazu).
pub fn wallpaper(mon: RECT) -> Option<Img> {
    let load = |path: &HSTRING| -> Result<Img> {
        unsafe {
            let f = factory()?;
            let d = f.CreateDecoderFromFilename(path, None, GENERIC_READ, WICDecodeMetadataCacheOnDemand)?;
            let mut i = cover_fit(&f, &d.GetFrame(0)?.cast()?, 160, 90)?;
            let mut px = (*i.px).clone();
            blur(&mut px, 160, 90, 4);
            i.px = Arc::new(px);
            Ok(i)
        }
    };
    let own = || -> Result<Img> {
        unsafe {
            let dw: IDesktopWallpaper = CoCreateInstance(&DesktopWallpaper, None, CLSCTX_ALL)?;
            for n in 0..dw.GetMonitorDevicePathCount()? {
                let id = dw.GetMonitorDevicePathAt(n)?;
                let rc = dw.GetMonitorRECT(PCWSTR(id.0));
                let hit = rc.map(|q| q.left == mon.left && q.top == mon.top).unwrap_or(false);
                let img = if hit {
                    let p = dw.GetWallpaper(PCWSTR(id.0))?;
                    let s = p.to_hstring()?;
                    CoTaskMemFree(Some(p.0 as _));
                    Some(load(&s))
                } else {
                    None
                };
                CoTaskMemFree(Some(id.0 as _));
                if let Some(i) = img {
                    return i;
                }
            }
            Err(E_FAIL.into())
        }
    };
    own().ok().or_else(|| {
        let p = std::env::var("APPDATA").ok()? + "\\Microsoft\\Windows\\Themes\\TranscodedWallpaper";
        load(&HSTRING::from(p)).ok()
    })
}

/// Ikona dowolnego elementu powłoki: pliku, skrótu albo `shell:AppsFolder\...`.
fn shell_icon(name: &str, size: i32) -> Result<Img> {
    unsafe {
        let f: IShellItemImageFactory = SHCreateItemFromParsingName(&HSTRING::from(name), None)?;
        let hb = f.GetImage(SIZE { cx: size, cy: size }, SIIGBF_ICONONLY)?;
        let mut bm = BITMAP::default();
        GetObjectW(hb, std::mem::size_of::<BITMAP>() as i32, Some(&mut bm as *mut _ as _));
        let (w, h) = (bm.bmWidth, bm.bmHeight.abs());
        let mut bi = BITMAPINFO {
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
        let mut px = vec![0u8; (w * h * 4) as usize];
        let dc = GetDC(None);
        let n = GetDIBits(dc, hb, 0, h as u32, Some(px.as_mut_ptr() as _), &mut bi, DIB_RGB_COLORS);
        ReleaseDC(None, dc);
        let _ = DeleteObject(hb);
        if n == 0 || w == 0 {
            return Err(E_FAIL.into());
        }
        // Stare ikony bez kanału alfa: potraktuj jako nieprzezroczyste.
        if px.chunks(4).all(|p| p[3] == 0) {
            px.chunks_mut(4).for_each(|p| p[3] = 255);
        }
        // Gdyby alfa nie była przemnożona, popraw ją.
        if px.chunks(4).any(|p| p[0] > p[3] || p[1] > p[3] || p[2] > p[3]) {
            for p in px.chunks_mut(4) {
                for c in 0..3 {
                    p[c] = (p[c] as u32 * p[3] as u32 / 255) as u8;
                }
            }
        }
        Ok(Img::new(w as u32, h as u32, px))
    }
}

/// Kopia ikony należącej do innego programu.
pub fn from_icon(h: HICON) -> Option<Img> {
    unsafe {
        let mut ii = ICONINFO::default();
        GetIconInfo(h, &mut ii).ok()?;
        let dc = GetDC(None);
        let read = |b: HBITMAP| -> Option<(i32, i32, Vec<u8>)> {
            let mut bm = BITMAP::default();
            if b.is_invalid() || GetObjectW(b, std::mem::size_of::<BITMAP>() as i32, Some(&mut bm as *mut _ as _)) == 0 {
                return None;
            }
            let (w, h) = (bm.bmWidth, bm.bmHeight.abs());
            if w <= 0 || h <= 0 || w > 512 || h > 1024 {
                return None;
            }
            let mut bi = BITMAPINFO {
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
            let mut px = vec![0u8; (w * h * 4) as usize];
            let n = GetDIBits(dc, b, 0, h as u32, Some(px.as_mut_ptr() as _), &mut bi, DIB_RGB_COLORS);
            (n != 0).then_some((w, h, px))
        };
        let (color, mask) = (read(ii.hbmColor), read(ii.hbmMask));
        ReleaseDC(None, dc);
        let _ = DeleteObject(ii.hbmColor);
        let _ = DeleteObject(ii.hbmMask);
        let (w, h, mut px) = match (color, &mask) {
            (Some(c), _) => c,
            // Ikona jednobarwna: w jednej bitmapie najpierw maska, pod nią obraz.
            (None, Some((w, h, m))) if h / 2 > 0 => {
                let half = (w * (h / 2) * 4) as usize;
                (*w, h / 2, m[half..2 * half].to_vec())
            }
            _ => return None,
        };
        if px.chunks(4).all(|p| p[3] == 0) {
            // Stare ikony bez przezroczystości w obrazie: o widoczności decyduje maska.
            for (i, p) in px.chunks_mut(4).enumerate() {
                let see = mask.as_ref().and_then(|m| m.2.get(i * 4)).map_or(true, |v| *v == 0);
                if see {
                    p[3] = 255;
                } else {
                    p.fill(0);
                }
            }
        } else {
            for p in px.chunks_mut(4) {
                for c in 0..3 {
                    p[c] = (p[c] as u32 * p[3] as u32 / 255) as u8;
                }
            }
        }
        Some(Img::new(w as u32, h as u32, px))
    }
}

/// Pamięć podręczna ikon. Ikony ładuje osobny wątek, żeby pisanie i animacje nie przycinały.
pub struct Icons {
    map: Arc<Mutex<HashMap<String, Option<Img>>>>,
    tx: Sender<String>,
}

impl Icons {
    pub fn new() -> Icons {
        let map: Arc<Mutex<HashMap<String, Option<Img>>>> = Default::default();
        let (tx, rx) = channel::<String>();
        let m = map.clone();
        let _ = std::thread::Builder::new().stack_size(512 * 1024).spawn(move || {
            com_init(true);
            while let Ok(name) = rx.recv() {
                let (size, path) = name.split_once('|').unwrap_or(("32", &name));
                let i = shell_icon(path, size.parse().unwrap_or(32)).ok();
                m.lock().unwrap().insert(name, i);
                post(M_ICON, 0, 0);
            }
        });
        Icons { map, tx }
    }

    pub fn get(&self, path: &str, size: i32) -> Option<Img> {
        let name = format!("{size}|{path}");
        let mut m = self.map.lock().unwrap();
        if let Some(i) = m.get(&name) {
            return i.clone();
        }
        m.insert(name.clone(), None);
        let _ = self.tx.send(name);
        None
    }

    /// Zapomina ikony, których nie ma na pasku (po zamknięciu wyszukiwarki).
    pub fn keep_only(&self, names: &[String]) {
        self.map.lock().unwrap().retain(|k, _| names.iter().any(|n| k.strip_prefix("32|") == Some(n)));
    }
}
