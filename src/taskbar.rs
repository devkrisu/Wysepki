//! Ukrywanie i przywracanie zwykłego paska zadań. Niczego nie zmieniamy na stałe:
//! okno paska jest tylko chowane, a miejsce po nim zostaje dla naszego.

use crate::apps;
use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::WindowsAndMessaging::*;

fn each(mut f: impl FnMut(HWND)) {
    unsafe {
        for class in [w!("Shell_TrayWnd"), w!("Shell_SecondaryTrayWnd")] {
            let mut prev = HWND::default();
            while let Ok(h) = FindWindowExW(None, prev, class, None) {
                if h.is_invalid() {
                    break;
                }
                // Nasze okno zasobnika ma tę samą klasę, ale nie jest paskiem.
                // Najpierw numer procesu: pytanie własnego okna o tytuł czekałoby na jego wątek.
                let mut pid = 0;
                GetWindowThreadProcessId(h, Some(&mut pid));
                if pid != GetCurrentProcessId() && apps::title(h) != "WysepkiZasobnik" {
                    f(h);
                }
                prev = h;
            }
        }
    }
}

pub fn hide() {
    each(|h| unsafe {
        if IsWindowVisible(h).as_bool() {
            let _ = ShowWindowAsync(h, SW_HIDE);
        }
    });
}

pub fn show() {
    each(|h| unsafe {
        let _ = ShowWindowAsync(h, SW_SHOWNA);
    });
}

/// Czy otwarta jest rozwijana lista ikon zasobnika.
pub fn tray_flyout_open() -> bool {
    unsafe {
        FindWindowW(w!("TopLevelWindowForOverflowXamlIsland"), None)
            .map(|h| IsWindowVisible(h).as_bool())
            .unwrap_or(false)
    }
}

/// Strażnik: malutki drugi proces, który oddaje pasek, nawet gdy program zostanie zabity.
pub fn spawn_guard() {
    if let Ok(exe) = std::env::current_exe() {
        let _ = std::process::Command::new(exe).arg("--guard").arg(std::process::id().to_string()).spawn();
    }
}

pub fn guard(pid: u32) {
    unsafe {
        if let Ok(h) = OpenProcess(PROCESS_SYNCHRONIZE, false, pid) {
            WaitForSingleObject(h, INFINITE);
            let _ = CloseHandle(h);
        }
    }
    show();
}
