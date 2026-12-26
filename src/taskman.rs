//! Otwieranie Menedżera zadań od razu na właściwym widoku.
//!
//! Menedżer nie ma do tego przełącznika i działa z uprawnieniami administratora, więc nie da się w nim
//! klikać z zewnątrz. Czyta za to przy starcie swój plik ustawień i tam wybieramy stronę oraz sortowanie.

use crate::*;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use windows::Win32::System::Diagnostics::ToolHelp::*;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum View {
    /// Lista procesów posortowana według pamięci.
    Memory,
    /// Strona Wydajność z wykresem procesora.
    Cpu,
}

/// Bit kolumny, według której lista jest teraz posortowana.
const SORTED: u64 = 0x200_0000;

/// Podmienia liczbę stojącą zaraz za `key`. `at` to początek przeszukiwania.
fn set_number(s: &mut String, at: usize, end: usize, key: &str, f: impl Fn(u64) -> u64) -> Option<()> {
    let from = at + s.get(at..end)?.find(key)? + key.len();
    let len = s[from..].find(|c: char| !c.is_ascii_digit())?;
    let v: u64 = s[from..from + len].parse().ok()?;
    s.replace_range(from..from + len, &f(v).to_string());
    Some(())
}

/// Strona, od której Menedżer zaczyna: 0 = Procesy, 1 = Wydajność.
const PAGE: &str = "\"DefaultStartPage\":";
/// Ostatnio oglądany wykres na stronie Wydajność: 0 = procesor, 1 = pamięć, dalej dyski i sieć.
const GRAPH: &str = "\"CurrentView\":";

fn set(s: &mut String, key: &str, v: u64) -> Option<()> {
    let end = s.len();
    if set_number(s, 0, end, key, |_| v).is_none() {
        let i = s.find('{')? + 1;
        s.insert_str(i, &format!("{key}{v},"));
    }
    Some(())
}

/// Kolumna, według której lista procesów jest teraz posortowana.
fn sorted(s: &str) -> Option<String> {
    let tab = s.find("\"TabId\":0,")?;
    let end = s[tab + 8..].find("\"TabId\":").map(|i| tab + 8 + i).unwrap_or(s.len());
    s[tab..end].split("\"ColElementId\":\"").skip(1).find_map(|p| {
        let f = &p[p.find("\"Flags\":")? + 8..];
        let n: u64 = f[..f.find(|c: char| !c.is_ascii_digit())?].parse().ok()?;
        (n & SORTED != 0).then(|| p.split('"').next().unwrap_or_default().to_string())
    })
}

fn get(s: &str, key: &str) -> Option<u64> {
    let t = &s[s.find(key)? + key.len()..];
    t[..t.find(|c: char| !c.is_ascii_digit())?].parse().ok()
}

/// Ustawienia użytkownika sprzed naszej zmiany, do oddania po zamknięciu Menedżera.
struct Before {
    page: u64,
    graph: u64,
    sort: Option<String>,
    view: View,
    /// Czy Menedżer zdążył się uruchomić i ile sekund na to czekamy.
    started: bool,
    wait: u32,
}

static BEFORE: Mutex<Option<Before>> = Mutex::new(None);

/// Cofa tylko to, co sami ustawiliśmy i czego użytkownik od tamtej pory nie zmienił.
fn undo(text: &str, b: &Before) -> Option<String> {
    let mut s = text.to_string();
    let ours = if b.view == View::Cpu { 1 } else { 0 };
    if get(&s, PAGE) == Some(ours) {
        set(&mut s, PAGE, b.page)?;
    }
    if b.view == View::Cpu && get(&s, GRAPH) == Some(0) {
        set(&mut s, GRAPH, b.graph)?;
    }
    if let (View::Memory, Some(c)) = (b.view, &b.sort) {
        if c != "TmColMemory" && sorted(&s).as_deref() == Some("TmColMemory") {
            sort_by(&mut s, c, false)?;
        }
    }
    (s != text).then_some(s)
}

fn settings() -> Option<PathBuf> {
    Some(Path::new(&std::env::var("LOCALAPPDATA").ok()?).join("Microsoft\\Windows\\TaskManager\\settings.json"))
}

/// Przez plik tymczasowy, żeby przerwany zapis nie zepsuł ustawień.
fn save(p: &Path, s: &str) -> bool {
    let tmp = p.with_extension("wysepki");
    let ok = std::fs::write(&tmp, s).is_ok() && std::fs::rename(&tmp, p).is_ok();
    if !ok {
        let _ = std::fs::remove_file(&tmp);
    }
    ok
}

/// Co sekundę: gdy Menedżer się zamknie, oddaj użytkownikowi jego stronę startową i sortowanie.
pub fn tidy() {
    let mut g = BEFORE.lock().unwrap();
    let Some(b) = &mut *g else { return };
    if running() {
        b.started = true;
        return;
    }
    b.wait += 1;
    if !b.started && b.wait < 30 {
        return;
    }
    if let Some(p) = settings() {
        if let Some(s) = std::fs::read_to_string(&p).ok().and_then(|t| undo(&t, b)) {
            save(&p, &s);
        }
    }
    *g = None;
}

/// Ustawia sortowanie listy procesów (zakładka 0) według kolumny `col`.
fn sort_by(s: &mut String, col: &str, descending: bool) -> Option<()> {
    let tab = s.find("\"TabId\":0,")?;
    let end = |s: &String| s[tab + 8..].find("\"TabId\":").map(|i| tab + 8 + i).unwrap_or(s.len());
    let names: Vec<String> = s[tab..end(s)]
        .split("\"ColElementId\":\"")
        .skip(1)
        .filter_map(|p| p.split('"').next())
        .map(|n| n.to_string())
        .collect();
    if !names.iter().any(|n| n == col) {
        return None;
    }
    for n in names {
        let e = end(s);
        let at = tab + s[tab..e].find(&format!("\"ColElementId\":\"{n}\""))?;
        set_number(s, at, e, "\"Flags\":", |v| if n == col { v | SORTED } else { v & !SORTED })?;
        if n == col && descending {
            // 1 = malejąco: największe zużycie na górze
            set_number(s, at, e, "\"SortDir\":", |_| 1)?;
        }
    }
    Some(())
}

fn prepare(text: &str, view: View) -> Option<String> {
    let mut s = text.to_string();
    match view {
        View::Memory => {
            sort_by(&mut s, "TmColMemory", true)?;
            set(&mut s, PAGE, 0)?;
        }
        View::Cpu => {
            set(&mut s, PAGE, 1)?;
            set(&mut s, GRAPH, 0)?;
        }
    }
    Some(s)
}

fn running() -> bool {
    unsafe {
        let Ok(h) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return false };
        let mut e = PROCESSENTRY32W { dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut found = false;
        let mut more = Process32FirstW(h, &mut e).is_ok();
        while more && !found {
            let n = e.szExeFile.iter().position(|c| *c == 0).unwrap_or(0);
            found = String::from_utf16_lossy(&e.szExeFile[..n]).eq_ignore_ascii_case("taskmgr.exe");
            more = Process32NextW(h, &mut e).is_ok();
        }
        let _ = CloseHandle(h);
        found
    }
}

/// Szybkie ponowne otwarcie: najpierw oddaj poprzednie ustawienia, żeby nie wziąć naszych za cudze.
fn tidy_now() {
    if let Some(b) = &mut *BEFORE.lock().unwrap() {
        b.started = true;
    }
    tidy();
}

pub fn open(view: View) {
    // Otwarty Menedżer sam nie wychodzi na wierzch po ponownym uruchomieniu, a widoku już nie zmieni.
    if let Ok(h) = unsafe { FindWindowW(w!("TaskManagerWindow"), None) } {
        if unsafe { IsWindowVisible(h) }.as_bool() {
            return apps::activate(h);
        }
    }
    // Zamykający się Menedżer nadpisałby nasze ustawienia swoimi.
    if !running() {
        tidy_now();
        let text = settings().and_then(|p| Some((std::fs::read_to_string(&p).ok()?, p)));
        if let Some((s, (t, p))) = text.and_then(|(t, p)| Some((prepare(&t, view)?, (t, p)))) {
            if save(&p, &s) {
                let (page, graph, sort) = (get(&t, PAGE).unwrap_or(0), get(&t, GRAPH).unwrap_or(0), sorted(&t));
                *BEFORE.lock().unwrap() = Some(Before { page, graph, sort, view, started: false, wait: 0 });
            }
        }
    }
    apps::run("taskmgr.exe", "open", "");
}

#[cfg(test)]
mod tests {
    use super::*;

    const S: &str = r#"{"Full":{"Left":-5},"ListSettings":{"Lists":[{"TabId":0,"Columns":[{"ColElementId":"TmColCPUPercent","ColOrder":7,"SortDir":1,"Flags":35980288},{"ColElementId":"TmColMemory","ColOrder":8,"SortDir":0,"Flags":2425856}]},{"TabId":3,"Columns":[{"ColElementId":"TmColStartupStatus","SortDir":1,"Flags":34603520}]}]},"CurrentView":1}"#;

    #[test]
    fn pamiec_sortuje_liste() {
        let s = prepare(S, View::Memory).unwrap();
        assert!(s.starts_with("{\"DefaultStartPage\":0,"));
        assert!(s.contains(r#""TmColCPUPercent","ColOrder":7,"SortDir":1,"Flags":2425856"#), "{s}");
        assert!(s.contains(r#""TmColMemory","ColOrder":8,"SortDir":1,"Flags":35980288"#), "{s}");
        // Inne zakładki zostają nietknięte.
        assert!(s.contains(r#""TmColStartupStatus","SortDir":1,"Flags":34603520"#));
        assert_eq!(prepare(&s, View::Memory).unwrap(), s);
    }

    #[test]
    fn procesor_zmienia_tylko_strone() {
        let s = prepare(S, View::Cpu).unwrap();
        assert_eq!(s.replacen("\"DefaultStartPage\":1,", "", 1), S.replace("\"CurrentView\":1", "\"CurrentView\":0"));
        assert!(prepare(&s, View::Memory).unwrap().contains("\"DefaultStartPage\":0"));
    }

    #[test]
    fn oddaje_ustawienia_uzytkownika() {
        let before = |view| Before { page: 3, graph: 1, sort: sorted(S), view, started: true, wait: 0 };
        assert_eq!(sorted(S).as_deref(), Some("TmColCPUPercent"));
        let mem = prepare(S, View::Memory).unwrap();
        assert_eq!(sorted(&mem).as_deref(), Some("TmColMemory"));
        let back = undo(&mem, &before(View::Memory)).unwrap();
        assert_eq!((get(&back, PAGE), sorted(&back).as_deref()), (Some(3), Some("TmColCPUPercent")));
        // Użytkownik sam wybrał inną stronę w trakcie: nie ruszamy.
        let mut other = prepare(S, View::Cpu).unwrap();
        set(&mut other, PAGE, 5).unwrap();
        set(&mut other, GRAPH, 2).unwrap();
        assert_eq!(undo(&other, &before(View::Cpu)), None);
        let cpu = undo(&prepare(S, View::Cpu).unwrap(), &before(View::Cpu)).unwrap();
        assert_eq!((get(&cpu, PAGE), get(&cpu, GRAPH)), (Some(3), Some(1)));
    }

    #[test]
    fn obcy_plik_zostaje_w_spokoju() {
        assert_eq!(prepare("", View::Cpu), None);
        assert_eq!(prepare("{\"a\":1}", View::Memory), None);
    }
}
