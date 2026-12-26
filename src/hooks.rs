//! Globalne skróty: samo Win otwiera wyszukiwarkę, Alt+Tab nasz przełącznik.
//! Działa we własnym wątku, żeby klawiatura nigdy nie czekała na rysowanie.

use crate::*;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use windows::Win32::Foundation::*;
use windows::Win32::System::SystemInformation::GetTickCount64;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

const MARK: usize = 0x5759_5345; // nasze własne zdarzenia, które hak ma pominąć
static WIN_DOWN: AtomicBool = AtomicBool::new(false);
static WIN_USED: AtomicBool = AtomicBool::new(false);
pub static SWITCHING: AtomicBool = AtomicBool::new(false);
/// Aktywne okno zajmuje cały ekran (gra, film) – wtedy Win działa po staremu.
pub static FULLSCREEN: AtomicBool = AtomicBool::new(false);
/// Ostatni znak życia wątku okien. Gdyby zawisł, klawisze wracają do Windows.
pub static ALIVE: AtomicU64 = AtomicU64::new(0);
/// Klawisze, których wciśnięcie zatrzymaliśmy. Tylko ich puszczenie też wolno zatrzymać,
/// inaczej klawisz trzymany przed Alt+Tab zostałby dla systemu wciśnięty na zawsze.
static EATEN: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];
static EATEN_AT: AtomicU64 = AtomicU64::new(0);
/// Sami widzieliśmy wciśnięcie Alta. Jeśli nie (np. w oknie administratora),
/// przełącznik Windows już działa i nie wolno otwierać obok niego naszego.
static ALT_SEEN: AtomicBool = AtomicBool::new(false);

pub fn key(vk: u16, up: bool) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(vk),
                dwFlags: if up { KEYEVENTF_KEYUP } else { KEYBD_EVENT_FLAGS(0) },
                dwExtraInfo: MARK,
                ..Default::default()
            },
        },
    }
}

pub fn send(keys: &[INPUT]) {
    unsafe { SendInput(keys, std::mem::size_of::<INPUT>() as i32) };
}

/// Pusty klawisz: Windows widzi „coś" między Win/Alt w dół i w górę, więc nie otwiera Start ani menu.
pub fn dummy() {
    send(&[key(0xE8, false), key(0xE8, true)]);
}

/// Czy klawisz jest wciśnięty. Wewnątrz haka: stan sprzed obsługiwanego zdarzenia.
pub fn held(vk: VIRTUAL_KEY) -> bool {
    unsafe { GetAsyncKeyState(vk.0 as i32) < 0 }
}

fn eat(vk: VIRTUAL_KEY) -> LRESULT {
    EATEN[vk.0 as usize / 64 % 4].fetch_or(1 << (vk.0 % 64), Relaxed);
    EATEN_AT.store(unsafe { GetTickCount64() }, Relaxed);
    LRESULT(1)
}

fn was_eaten(vk: VIRTUAL_KEY) -> bool {
    let bit = 1 << (vk.0 % 64);
    EATEN[vk.0 as usize / 64 % 4].fetch_and(!bit, Relaxed) & bit != 0
}

fn cancel_switch() {
    if SWITCHING.swap(false, Relaxed) {
        post(M_SW_CANCEL, 0, 0);
    }
}

unsafe extern "system" fn hook(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let pass = || CallNextHookEx(None, code, wp, lp);
    if code != 0 {
        return pass();
    }
    let k = &*(lp.0 as *const KBDLLHOOKSTRUCT);
    if k.dwExtraInfo == MARK {
        return pass();
    }
    let down = wp.0 as u32 == WM_KEYDOWN || wp.0 as u32 == WM_SYSKEYDOWN;
    let vk = VIRTUAL_KEY(k.vkCode as u16);
    if !down && was_eaten(vk) {
        return LRESULT(1);
    }
    // Klawisz trzymany po zakończeniu przełączania powtarza się dalej: te powtórki też zatrzymujemy.
    // Stary znacznik (puszczenie nam umknęło) kasujemy, bo nowe wciśnięcie ma przejść w całości.
    if down && !SWITCHING.load(Relaxed) && was_eaten(vk) && GetTickCount64() - EATEN_AT.load(Relaxed) < 1100 {
        return eat(vk);
    }

    if GetTickCount64().saturating_sub(ALIVE.load(Relaxed)) > 4000 {
        cancel_switch();
        WIN_DOWN.store(false, Relaxed);
        return pass();
    }

    if vk == VK_LWIN || vk == VK_RWIN {
        if down {
            // Puszczenie Win na ekranie blokady do nas nie dociera, dlatego nowe
            // wciśnięcie rozpoznajemy po stanie klawisza, a nie po własnej fladze.
            if !held(vk) {
                WIN_DOWN.store(true, Relaxed);
                WIN_USED.store(false, Relaxed);
            }
        } else if WIN_DOWN.swap(false, Relaxed) && !WIN_USED.load(Relaxed) && !FULLSCREEN.load(Relaxed) {
            send(&[key(0xE8, false), key(0xE8, true), key(vk.0, true)]);
            post(M_SEARCH, 0, 0);
            return LRESULT(1);
        }
        return pass();
    }
    if down && WIN_DOWN.load(Relaxed) {
        WIN_USED.store(true, Relaxed);
    }

    let alt = vk == VK_LMENU || vk == VK_RMENU || vk == VK_MENU;
    if alt {
        ALT_SEEN.store(down, Relaxed);
    }
    if SWITCHING.load(Relaxed) {
        if alt {
            // Prawy Alt służy do polskich liter w filtrze: liczy się puszczenie ostatniego z Altów.
            let other = held(if vk == VK_RMENU { VK_LMENU } else { VK_RMENU });
            if !down && other {
                ALT_SEEN.store(true, Relaxed);
            } else if !down {
                SWITCHING.store(false, Relaxed);
                post(M_SW_COMMIT, 0, 0);
            }
            return pass();
        }
        if !held(VK_MENU) {
            // Alt puszczono poza naszym zasięgiem (UAC, Ctrl+Alt+Del): oddaj klawiaturę.
            cancel_switch();
            return pass();
        }
        let shift = vk == VK_LSHIFT || vk == VK_RSHIFT || vk == VK_SHIFT;
        if shift || !down {
            return pass();
        }
        if vk == VK_ESCAPE {
            SWITCHING.store(false, Relaxed);
        }
        post(M_SW_KEY, vk.0 as usize, held(VK_SHIFT) as isize);
        return eat(vk);
    }
    if down && vk == VK_TAB && k.flags.contains(LLKHF_ALTDOWN) && ALT_SEEN.load(Relaxed) && !held(VK_CONTROL) {
        SWITCHING.store(true, Relaxed);
        dummy();
        post(M_SW_KEY, VK_TAB.0 as usize, held(VK_SHIFT) as isize);
        return eat(vk);
    }
    pass()
}

pub fn start() {
    unsafe { ALIVE.store(GetTickCount64(), Relaxed) };
    let _ = std::thread::Builder::new().stack_size(128 * 1024).spawn(|| unsafe {
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST);
        let set = || SetWindowsHookExW(WH_KEYBOARD_LL, Some(hook), None, 0).ok();
        let mut h = set();
        // Windows potrafi po cichu usunąć hak po chwilowym zawieszeniu systemu, więc go odnawiamy.
        SetTimer(None, 0, 60_000, None);
        let mut m = MSG::default();
        while GetMessageW(&mut m, None, 0, 0).0 > 0 {
            if m.message == WM_TIMER && !WIN_DOWN.load(Relaxed) && !SWITCHING.load(Relaxed) {
                if let Some(new) = set() {
                    if let Some(old) = h.replace(new) {
                        let _ = UnhookWindowsHookEx(old);
                    }
                }
            }
        }
    });
}
