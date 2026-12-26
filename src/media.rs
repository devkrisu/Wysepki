//! Co teraz gra: Spotify, przeglądarka i wszystko, co zgłasza odtwarzanie do Windows.

use crate::gfx::Img;
use crate::*;
use std::sync::mpsc::{channel, RecvTimeoutError, Sender};
use std::sync::Mutex;
use std::time::Duration;
use windows::core::Result;
use windows::Media::Control::*;
use windows::Storage::Streams::DataReader;

#[derive(Clone, Default)]
pub struct Now {
    pub title: String,
    pub artist: String,
    pub playing: bool,
    pub cover: Option<Img>,
}

#[derive(Clone, Copy)]
pub enum Cmd {
    Toggle,
    Prev,
    Next,
}

pub static NOW: Mutex<Option<Now>> = Mutex::new(None);

type Manager = GlobalSystemMediaTransportControlsSessionManager;

pub fn start() -> Sender<Cmd> {
    let (tx, rx) = channel();
    let _ = std::thread::Builder::new().stack_size(256 * 1024).spawn(move || {
        com_init(false);
        let mut mgr: Option<Manager> = None;
        loop {
            let cmd = match rx.recv_timeout(Duration::from_millis(1000)) {
                Ok(c) => Some(c),
                Err(RecvTimeoutError::Timeout) => None,
                Err(_) => return,
            };
            if mgr.is_none() {
                mgr = Manager::RequestAsync().and_then(|a| a.get()).ok();
            }
            let Some(m) = &mgr else { continue };
            if let (Some(c), Ok(s)) = (cmd, m.GetCurrentSession()) {
                let _ = match c {
                    Cmd::Toggle => s.TryTogglePlayPauseAsync().and_then(|a| a.get()),
                    Cmd::Prev => s.TrySkipPreviousAsync().and_then(|a| a.get()),
                    Cmd::Next => s.TrySkipNextAsync().and_then(|a| a.get()),
                };
                std::thread::sleep(Duration::from_millis(120));
            }
            update(m);
        }
    });
    tx
}

fn update(m: &Manager) {
    let old = NOW.lock().unwrap().clone();
    let new = read(m, old.as_ref()).ok().filter(|n| !n.title.is_empty());
    let same = match (&old, &new) {
        (None, None) => true,
        (Some(a), Some(b)) => {
            a.title == b.title && a.playing == b.playing && a.artist == b.artist && a.cover.is_some() == b.cover.is_some()
        }
        _ => false,
    };
    if !same {
        *NOW.lock().unwrap() = new;
        post(M_MEDIA, 0, 0);
    }
}

fn read(m: &Manager, old: Option<&Now>) -> Result<Now> {
    let s = m.GetCurrentSession()?;
    let status = s.GetPlaybackInfo()?.PlaybackStatus()?;
    let p = s.TryGetMediaPropertiesAsync()?.get()?;
    let mut n = Now {
        title: p.Title()?.to_string(),
        artist: p.Artist()?.to_string(),
        playing: status == GlobalSystemMediaTransportControlsSessionPlaybackStatus::Playing,
        cover: None,
    };
    n.cover = match old {
        Some(o) if o.title == n.title && o.artist == n.artist && o.cover.is_some() => o.cover.clone(),
        _ => cover(&p).ok(),
    };
    Ok(n)
}

fn cover(p: &GlobalSystemMediaTransportControlsSessionMediaProperties) -> Result<Img> {
    let st = p.Thumbnail()?.OpenReadAsync()?.get()?;
    let size = (st.Size()? as u32).min(4 << 20);
    let rd = DataReader::CreateDataReader(&st)?;
    let got = rd.LoadAsync(size)?.get()?;
    let mut buf = vec![0u8; got as usize];
    rd.ReadBytes(&mut buf)?;
    let mut img = images::decode(&buf, 56, 56)?;
    images::round(&mut img, 12.0);
    Ok(img)
}
