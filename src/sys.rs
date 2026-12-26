//! Procesor, pamięć, dźwięk, sieć, bateria i zegar.

use std::collections::VecDeque;
use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Media::Audio::Endpoints::*;
use windows::Win32::Media::Audio::*;
use windows::Win32::NetworkManagement::IpHelper::*;
use windows::Win32::NetworkManagement::Ndis::IfOperStatusUp;
use windows::Win32::System::Com::*;
use windows::Win32::System::Power::*;
use windows::Win32::System::SystemInformation::*;
use windows::Win32::System::Threading::GetSystemTimes;

#[derive(Default)]
pub struct Sys {
    prev: (u64, u64),
    pub cpu: f32,
    pub hist: VecDeque<f32>,
    pub mem: u32,
    pub mem_gb: f32,
    pub vol: f32,
    pub mute: bool,
    /// None = brak sieci, Some(true) = Wi-Fi, Some(false) = kabel
    pub net: Option<bool>,
    pub battery: Option<u8>,
    audio: Option<(IAudioEndpointVolume, IAudioMeterInformation)>,
    n: u32,
}

impl Sys {
    /// Wywoływane co sekundę.
    pub fn tick(&mut self) {
        unsafe {
            let (mut i, mut k, mut u) = (FILETIME::default(), FILETIME::default(), FILETIME::default());
            if GetSystemTimes(Some(&mut i), Some(&mut k), Some(&mut u)).is_ok() {
                let v = |f: FILETIME| ((f.dwHighDateTime as u64) << 32) | f.dwLowDateTime as u64;
                let (idle, total) = (v(i), v(k) + v(u));
                let (di, dt) = (idle.wrapping_sub(self.prev.0), total.wrapping_sub(self.prev.1));
                if self.prev.1 != 0 && dt > 0 {
                    self.cpu = 100.0 * (1.0 - di as f32 / dt as f32);
                }
                self.prev = (idle, total);
                while self.hist.len() < 13 {
                    self.hist.push_back(0.0);
                }
                self.hist.push_back(self.cpu);
                if self.hist.len() > 14 {
                    self.hist.pop_front();
                }
            }
            let mut m = MEMORYSTATUSEX { dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
            if GlobalMemoryStatusEx(&mut m).is_ok() {
                self.mem = m.dwMemoryLoad;
                self.mem_gb = (m.ullTotalPhys - m.ullAvailPhys) as f32 / (1u64 << 30) as f32;
            }
            if self.n % 5 == 0 {
                self.audio = open_audio().ok();
                self.net = network();
                let mut p = SYSTEM_POWER_STATUS::default();
                self.battery = (GetSystemPowerStatus(&mut p).is_ok()
                    && p.BatteryFlag & 128 == 0
                    && p.BatteryLifePercent <= 100)
                    .then_some(p.BatteryLifePercent);
            }
            self.read_volume();
            self.n += 1;
        }
    }

    /// Domyślne wyjście właśnie się zmieniło: ikona i kółko myszy mają sterować nowym.
    pub fn reopen_audio(&mut self) {
        self.audio = open_audio().ok();
    }

    pub fn read_volume(&mut self) {
        if let Some((v, _)) = &self.audio {
            unsafe {
                self.vol = v.GetMasterVolumeLevelScalar().unwrap_or(0.0);
                self.mute = v.GetMute().map(|b| b.as_bool()).unwrap_or(false);
            }
        }
    }

    pub fn change_volume(&mut self, d: f32) {
        if let Some((v, _)) = &self.audio {
            unsafe {
                let now = v.GetMasterVolumeLevelScalar().unwrap_or(0.0);
                let _ = v.SetMasterVolumeLevelScalar((now + d).clamp(0.0, 1.0), std::ptr::null());
                if d > 0.0 {
                    let _ = v.SetMute(false, std::ptr::null());
                }
            }
        }
        self.read_volume();
    }

    /// Aktualny poziom dźwięku (0..1) – napędza słupki przy muzyce.
    pub fn peak(&self) -> f32 {
        self.audio.as_ref().and_then(|(_, m)| unsafe { m.GetPeakValue().ok() }).unwrap_or(0.0)
    }
}

fn open_audio() -> Result<(IAudioEndpointVolume, IAudioMeterInformation)> {
    unsafe {
        let en: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let d = en.GetDefaultAudioEndpoint(eRender, eMultimedia)?;
        Ok((d.Activate(CLSCTX_ALL, None)?, d.Activate(CLSCTX_ALL, None)?))
    }
}

fn network() -> Option<bool> {
    unsafe {
        let mut size = 16 * 1024u32;
        for _ in 0..3 {
            // u64, żeby bufor był wyrównany
            let mut buf = vec![0u64; size as usize / 8 + 1];
            let first = buf.as_mut_ptr() as *mut IP_ADAPTER_ADDRESSES_LH;
            let e = GetAdaptersAddresses(0, GAA_FLAG_INCLUDE_GATEWAYS, None, Some(first), &mut size);
            if e == ERROR_BUFFER_OVERFLOW.0 {
                continue;
            }
            if e != 0 {
                return None;
            }
            let mut p = first;
            let mut found = None;
            while !p.is_null() {
                let a = &*p;
                if a.OperStatus == IfOperStatusUp && !a.FirstGatewayAddress.is_null() {
                    if a.IfType == 71 {
                        return Some(true);
                    }
                    found = Some(false);
                }
                p = a.Next;
            }
            return found;
        }
        None
    }
}

const DAYS: [&str; 7] = ["niedz.", "pon.", "wt.", "śr.", "czw.", "pt.", "sob."];

/// ("24 czw.", "12:13")
pub fn clock() -> (String, String) {
    let t = unsafe { GetLocalTime() };
    (
        format!("{} {}", t.wDay, DAYS[t.wDayOfWeek as usize % 7]),
        format!("{}:{:02}", t.wHour, t.wMinute),
    )
}
