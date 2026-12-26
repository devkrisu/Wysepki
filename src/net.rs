//! Sieć i Bluetooth do panelu: połączenia, prędkość pobierania i podłączone urządzenia.

use crate::*;
use std::collections::VecDeque;
use std::net::Ipv4Addr;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::{Mutex, Once};
use std::time::{Duration, Instant};
use windows::core::{Result, RuntimeType, GUID, HSTRING, PCWSTR};
use windows::Devices::Radios::*;
use windows::Foundation::{AsyncStatus, IAsyncOperation};
use windows::Win32::Devices::DeviceAndDriverInstallation::*;
use windows::Win32::Devices::Properties::*;
use windows::Win32::Foundation::*;
use windows::Win32::NetworkManagement::IpHelper::*;
use windows::Win32::NetworkManagement::Ndis::*;
use windows::Win32::Networking::WinSock::*;
use windows::Win32::System::Com::{CoIncrementMTAUsage, CoUninitialize};

#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    Wired,
    Wifi,
    Vpn,
    Other,
}

#[derive(Clone, PartialEq)]
pub struct Link {
    pub name: String,
    pub desc: String,
    pub kind: Kind,
    pub ip: String,
    /// bity na sekundę, 0 = nieznana
    pub speed: u64,
    /// tędy idzie ruch do internetu
    pub main: bool,
}

#[derive(Clone, PartialEq, Default)]
pub struct Snapshot {
    pub online: bool,
    pub links: Vec<Link>,
    /// bajty na sekundę na głównym połączeniu
    pub down: u64,
    pub up: u64,
    /// ostatnie 40 próbek (pobieranie, wysyłanie), od najstarszej
    pub hist: Vec<(u64, u64)>,
    /// None = komputer nie ma Bluetooth
    pub bt: Option<bool>,
    /// tylko urządzenia połączone w tej chwili
    pub bt_devices: Vec<String>,
}

pub enum Cmd {
    Bluetooth(bool),
}

pub static STATE: Mutex<Option<Snapshot>> = Mutex::new(None);

/// Numer ostatniego uruchomienia. Zmieniany i sprawdzany tylko przy zajętym STATE,
/// żeby kończący się wątek nie skasował danych świeżo otwartego panelu.
static GEN: AtomicU32 = AtomicU32::new(0);

const TICK: Duration = Duration::from_secs(1);
const BT_EVERY: Duration = Duration::from_secs(5);
const HIST: usize = 40;

/// Wątek żyje tak długo, jak zwrócony Sender (czyli otwarty panel).
pub fn start() -> Sender<Cmd> {
    let (tx, rx) = channel();
    let gen = {
        let _state = STATE.lock().unwrap();
        GEN.fetch_add(1, Relaxed).wrapping_add(1)
    };
    let _ = std::thread::Builder::new().stack_size(256 * 1024).spawn(move || {
        // Biblioteka windows trzyma fabryki WinRT w pamięci podręcznej na zawsze, więc
        // COM nie może się całkiem zamknąć po naszym CoUninitialize.
        static KEEP: Once = Once::new();
        KEEP.call_once(|| {
            let _ = unsafe { CoIncrementMTAUsage() };
        });
        com_init(false);
        work(gen, rx);
        unsafe { CoUninitialize() };
        let mut state = STATE.lock().unwrap();
        if GEN.load(Relaxed) == gen {
            *state = None;
        }
    });
    tx
}

fn work(gen: u32, rx: Receiver<Cmd>) {
    let mut s = Snapshot::default();
    let mut hist: VecDeque<(u64, u64)> = VecDeque::with_capacity(HIST);
    let mut meter = Meter::default();
    let mut next = Instant::now();
    let mut bt_at: Option<Instant> = None;
    loop {
        match rx.recv_timeout(next.saturating_duration_since(Instant::now())) {
            Ok(Cmd::Bluetooth(on)) => {
                set_bluetooth(on);
                read_bluetooth(&mut s);
                bt_at = Some(Instant::now());
            }
            Err(RecvTimeoutError::Timeout) => {
                // Od teraz, a nie od planu: po uśpieniu komputera nie nadrabiamy zaległości.
                next = Instant::now() + TICK;
                if bt_at.map_or(true, |t| t.elapsed() >= BT_EVERY) {
                    read_bluetooth(&mut s);
                    bt_at = Some(Instant::now());
                }
                let (links, main) = links();
                s.online = online(main.is_some());
                s.links = links;
                let rates = meter.read(main);
                (s.down, s.up) = rates.unwrap_or_default();
                if let Some(r) = rates {
                    if hist.len() == HIST {
                        hist.pop_front();
                    }
                    hist.push_back(r);
                }
                s.hist = hist.iter().copied().collect();
            }
            Err(RecvTimeoutError::Disconnected) => return,
        }
        {
            let mut state = STATE.lock().unwrap();
            if GEN.load(Relaxed) != gen {
                return; // panel otwarto ponownie, dane podaje już nowszy wątek
            }
            *state = Some(s.clone());
        }
        post(M_NET, 0, 0);
    }
}

// ---------------------------------------------------------------- przepustowość

/// Liczniki jednego interfejsu z poprzedniej próbki.
#[derive(Default)]
struct Meter(Option<(u32, Instant, u64, u64)>);

impl Meter {
    /// None = pierwszy pomiar albo właśnie zmieniło się główne połączenie.
    fn read(&mut self, main: Option<u32>) -> Option<(u64, u64)> {
        let old = self.0.take();
        let row = row(main?)?;
        let now = Instant::now();
        self.0 = Some((row.InterfaceIndex, now, row.InOctets, row.OutOctets));
        let (index, t, down, up) = old?;
        if index != row.InterfaceIndex {
            return None;
        }
        let dt = now.duration_since(t).as_secs_f64().max(0.001);
        // Po zresetowaniu karty liczniki ruszają od zera – wtedy po prostu 0.
        let per_sec = |a: u64, b: u64| (b.saturating_sub(a) as f64 / dt) as u64;
        Some((per_sec(down, row.InOctets), per_sec(up, row.OutOctets)))
    }
}

fn row(index: u32) -> Option<MIB_IF_ROW2> {
    let mut r = MIB_IF_ROW2 { InterfaceIndex: index, ..Default::default() };
    unsafe { GetIfEntry2(&mut r) }.is_ok().then_some(r)
}

// ---------------------------------------------------------------- połączenia

/// Stan połączenia zna sam Windows, więc niczego nie wysyłamy.
fn online(has_route: bool) -> bool {
    let mut h = NL_NETWORK_CONNECTIVITY_HINT::default();
    if unsafe { GetNetworkConnectivityHint(&mut h) }.is_err() {
        return has_route;
    }
    let level = h.ConnectivityLevel;
    if level == NetworkConnectivityLevelHintUnknown || level == NetworkConnectivityLevelHintHidden {
        // System sam nie wie – trasa domyślna to najlepsza wskazówka.
        return has_route;
    }
    level == NetworkConnectivityLevelHintInternetAccess
}

/// Interfejs, którym system wysłałby pakiet do internetu (to tylko odczyt tablicy tras).
/// Uwzględnia też VPN-y, które zamiast trasy domyślnej dodają dwie połówki 0.0.0.0/1.
fn best() -> Option<u32> {
    let mut i = 0;
    let e = unsafe { GetBestInterface(u32::from(Ipv4Addr::new(1, 1, 1, 1)).to_be(), &mut i) };
    (e == 0 && i != 0).then_some(i)
}

/// Połączenia warte pokazania (główne na początku) i numer głównego interfejsu.
fn links() -> (Vec<Link>, Option<u32>) {
    let best = best();
    let mut found: Vec<(Link, String)> = Vec::new();
    for (index, ip, gateway) in addresses() {
        let Some(r) = row(index) else { continue };
        let main = best == Some(index);
        if r.PhysicalMediumType == NdisPhysicalMediumBluetooth || r.Type == IF_TYPE_SOFTWARE_LOOPBACK {
            continue;
        }
        let desc = text(&r.Description);
        if is_vpn(&r, &desc) {
            let alias = text(&r.Alias);
            // Szybkość tunelu to stała wpisana w sterownik, więc jej nie podajemy.
            let link = Link { name: vpn_name(&alias, &desc), desc, kind: Kind::Vpn, ip, speed: 0, main };
            found.push((link, alias));
            continue;
        }
        // Bez bramy to sieć wewnętrzna: Default Switch z Hyper-V, VMware host-only, hotspot.
        if !gateway && !main {
            continue;
        }
        // Przy przełączniku Hyper-V adres IP ma karta wirtualna, a kabel jest w fizycznej pod nią.
        let phys = if is_physical(&r) { Some(r) } else { below(index) };
        let real = phys.as_ref().unwrap_or(&r);
        let kind = match (real.Type, phys.is_some()) {
            (IF_TYPE_IEEE80211, _) => Kind::Wifi,
            (IF_TYPE_ETHERNET_CSMACD, true) => Kind::Wired,
            _ => Kind::Other,
        };
        let speed = match real.ReceiveLinkSpeed {
            u64::MAX => 0,
            _ if phys.is_none() => 0,
            v => v,
        };
        let alias = text(&real.Alias);
        found.push((Link { name: plain_name(&alias), desc: text(&real.Description), kind, ip, speed, main }, alias));
    }
    // Dwie karty o tej samej nazwie muszą się dać odróżnić, więc wracają do nazw z systemu.
    let names: Vec<String> = found.iter().map(|(l, _)| l.name.clone()).collect();
    let mut out: Vec<Link> = Vec::with_capacity(found.len());
    for (mut l, alias) in found {
        if names.iter().filter(|n| **n == l.name).count() > 1 {
            l.name = alias;
        }
        out.push(l);
    }
    out.sort_by_key(|l| !l.main);
    (out, best)
}

/// (numer interfejsu, adres IPv4, czy ma bramę) dla działających kart.
fn addresses() -> Vec<(u32, String, bool)> {
    let mut out = Vec::new();
    let flags = GAA_FLAG_INCLUDE_GATEWAYS | GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER;
    let mut size = 16 * 1024u32;
    for _ in 0..3 {
        // u64, żeby bufor był wyrównany
        let mut buf = vec![0u64; size as usize / 8 + 1];
        let first = buf.as_mut_ptr() as *mut IP_ADAPTER_ADDRESSES_LH;
        let e = unsafe { GetAdaptersAddresses(AF_INET.0 as u32, flags, None, Some(first), &mut size) };
        if e == ERROR_BUFFER_OVERFLOW.0 {
            continue;
        }
        if e != 0 {
            return out;
        }
        let mut p = first as *const IP_ADAPTER_ADDRESSES_LH;
        while let Some(a) = unsafe { p.as_ref() } {
            p = a.Next;
            if a.OperStatus != IfOperStatusUp {
                continue;
            }
            if let Some(ip) = unsafe { ipv4(a) } {
                let index = unsafe { a.Anonymous1.Anonymous.IfIndex };
                out.push((index, ip.to_string(), !a.FirstGatewayAddress.is_null()));
            }
        }
        return out;
    }
    out
}

/// Pierwszy używany adres; 169.254.x.x pomijamy, bo oznacza brak prawdziwego.
unsafe fn ipv4(a: &IP_ADAPTER_ADDRESSES_LH) -> Option<Ipv4Addr> {
    let mut p = a.FirstUnicastAddress as *const IP_ADAPTER_UNICAST_ADDRESS_LH;
    while let Some(u) = p.as_ref() {
        p = u.Next;
        let sa = u.Address.lpSockaddr;
        if u.DadState != IpDadStatePreferred || sa.is_null() || (*sa).sa_family != AF_INET {
            continue;
        }
        let ip = Ipv4Addr::from(u32::from_be((*(sa as *const SOCKADDR_IN)).sin_addr.S_un.S_addr));
        if !ip.is_link_local() {
            return Some(ip);
        }
    }
    None
}

/// Bit 0 = karta sprzętowa, bit 2 = ma złącze.
fn is_physical(r: &MIB_IF_ROW2) -> bool {
    r.InterfaceAndOperStatusFlags._bitfield & 0b101 == 0b101
}

/// Działająca karta fizyczna, na której stoi interfejs wirtualny (droga w dół stosu NDIS).
fn below(index: u32) -> Option<MIB_IF_ROW2> {
    let mut t: *mut MIB_IFSTACK_TABLE = std::ptr::null_mut();
    unsafe {
        if GetIfStackTable(&mut t).is_err() || t.is_null() {
            return None;
        }
        let rows = std::slice::from_raw_parts((*t).Table.as_ptr(), (*t).NumEntries as usize);
        let mut seen = vec![index];
        let mut i = 0;
        let mut found = None;
        while i < seen.len() && found.is_none() {
            let high = seen[i];
            for r in rows.iter().filter(|r| r.HigherLayerInterfaceIndex == high) {
                let low = r.LowerLayerInterfaceIndex;
                if seen.contains(&low) {
                    continue;
                }
                seen.push(low);
                found = row(low).filter(|r| is_physical(r) && r.OperStatus == IfOperStatusUp);
                if found.is_some() {
                    break;
                }
            }
            i += 1;
        }
        FreeMibTable(t as *const _);
        found
    }
}

/// Znane VPN-y: (fragment opisu karty, nazwa dla człowieka; pusta = nic nie mówi).
const VPNS: [(&str, &str); 18] = [
    ("windscribe", "Windscribe"),
    ("nordlynx", "NordVPN"),
    ("nordvpn", "NordVPN"),
    ("proton", "Proton VPN"),
    ("mullvad", "Mullvad"),
    ("surfshark", "Surfshark"),
    ("expressvpn", "ExpressVPN"),
    ("cloudflare", "Cloudflare WARP"),
    ("tailscale", "Tailscale"),
    ("zerotier", "ZeroTier"),
    ("wireguard", "WireGuard"),
    ("openvpn", "OpenVPN"),
    ("anyconnect", "Cisco AnyConnect"),
    ("fortinet", "FortiClient"),
    ("wintun", ""),
    ("tap-", ""),
    ("vpn", ""),
    ("tunnel", ""),
];

fn known_vpn(s: &str) -> Option<&'static str> {
    let s = s.to_lowercase();
    VPNS.iter().find(|(k, _)| s.contains(k)).map(|v| v.1)
}

/// PPP, tunele i Wintun mają własne typy; TAP udaje zwykłą kartę i zdradza go tylko opis.
fn is_vpn(r: &MIB_IF_ROW2, desc: &str) -> bool {
    matches!(r.Type, IF_TYPE_PPP | IF_TYPE_TUNNEL | IF_TYPE_PROP_VIRTUAL) || known_vpn(desc).is_some()
}

fn vpn_name(alias: &str, desc: &str) -> String {
    // Nazwę nadaną przez program lub użytkownika zostawiamy, domyślną zamieniamy na markę.
    if plain_name(alias) != "Ethernet" {
        return alias.to_string();
    }
    match known_vpn(desc) {
        Some(n) if !n.is_empty() => n.to_string(),
        _ => "VPN".to_string(),
    }
}

/// "Ethernet 3" -> "Ethernet", "vEthernet (LAN)" -> "LAN"; własne nazwy użytkownika bez zmian.
fn plain_name(alias: &str) -> String {
    if let Some(n) = alias.strip_prefix("vEthernet (").and_then(|a| a.strip_suffix(')')) {
        return n.to_string();
    }
    let base = alias.trim_end_matches(|c: char| c.is_ascii_digit() || c == ' ' || c == '*');
    match base {
        "Ethernet" | "Połączenie lokalne" | "Local Area Connection" => "Ethernet".to_string(),
        "Wi-Fi" | "WiFi" => "Wi-Fi".to_string(),
        _ => alias.to_string(),
    }
}

fn text(s: &[u16]) -> String {
    let n = s.iter().position(|c| *c == 0).unwrap_or(s.len());
    String::from_utf16_lossy(&s[..n]).trim().to_string()
}

// ---------------------------------------------------------------- Bluetooth

fn read_bluetooth(s: &mut Snapshot) {
    // Błąd usługi to nie brak Bluetooth – zostaje poprzedni stan.
    if let Ok(on) = radio_state() {
        s.bt = on;
    }
    s.bt_devices = if s.bt == Some(true) { connected() } else { Vec::new() };
}

/// Zwykłe get() czekałoby bez końca, gdyby usługa Bluetooth się zawiesiła.
fn wait<T: RuntimeType + 'static>(op: IAsyncOperation<T>, limit: Duration) -> Result<T> {
    let t = Instant::now();
    while op.Status()? == AsyncStatus::Started {
        if t.elapsed() > limit {
            let _ = op.Cancel();
            return Err(ERROR_TIMEOUT.into());
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    op.GetResults()
}

/// Lista za każdym razem od nowa (ok. 1 ms), dzięki czemu widać też wyjęcie adaptera USB.
fn radios() -> Result<Vec<Radio>> {
    let all = wait(Radio::GetRadiosAsync()?, Duration::from_secs(2))?;
    Ok(all.into_iter().filter(|r| r.Kind() == Ok(RadioKind::Bluetooth)).collect())
}

fn radio_state() -> Result<Option<bool>> {
    let mut on = None;
    for r in radios()? {
        on = Some(on == Some(true) || r.State()? == RadioState::On);
    }
    Ok(on)
}

fn set_bluetooth(on: bool) {
    let limit = Duration::from_secs(5);
    let state = if on { RadioState::On } else { RadioState::Off };
    // Bez tej zgody Windows po cichu odrzuca zmianę; programom z pulpitu daje ją bez pytania.
    let _ = Radio::RequestAccessAsync().and_then(|o| wait(o, limit));
    for r in radios().unwrap_or_default() {
        let _ = r.SetStateAsync(state).and_then(|o| wait(o, limit));
    }
}

/// "Czy urządzenie jest teraz połączone". Brak nazwy w nagłówkach, ale ma to każde
/// urządzenie w systemie, a odczyt nie wymaga ładowania bibliotek WinRT.
const IS_CONNECTED: DEVPROPKEY =
    DEVPROPKEY { fmtid: GUID::from_u128(0x83da6326_97a6_4088_9453_a1923f573b29), pid: 15 };

/// Nazwy połączonych urządzeń: klasycznych (BTHENUM) i Low Energy (BTHLE), bez powtórzeń.
fn connected() -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for bus in ["BTHENUM", "BTHLE"] {
        for id in device_ids(bus) {
            // Pozostałe wpisy to usługi urządzenia, a nie ono samo.
            if !text(&id).to_uppercase().contains("\\DEV_") {
                continue;
            }
            let mut dev = 0;
            if unsafe { CM_Locate_DevNodeW(&mut dev, PCWSTR(id.as_ptr()), CM_LOCATE_DEVNODE_NORMAL) } != CR_SUCCESS {
                continue;
            }
            let mut on = [0u8; 1];
            if property(dev, &IS_CONNECTED, DEVPROP_TYPE_BOOLEAN, &mut on) != Some(1) || on[0] == 0 {
                continue;
            }
            let Some(name) = device_name(dev) else { continue };
            if !name.is_empty() && !out.contains(&name) {
                out.push(name);
            }
        }
    }
    out
}

/// Identyfikatory obecnych urządzeń z danej szyny, każdy zakończony zerem.
fn device_ids(bus: &str) -> Vec<Vec<u16>> {
    let bus = HSTRING::from(bus);
    let flags = CM_GETIDLIST_FILTER_ENUMERATOR | CM_GETIDLIST_FILTER_PRESENT;
    // Lista może urosnąć między pytaniem o rozmiar a odczytem.
    for _ in 0..3 {
        let mut len = 0;
        if unsafe { CM_Get_Device_ID_List_SizeW(&mut len, &bus, flags) } != CR_SUCCESS || len == 0 {
            break;
        }
        let mut buf = vec![0u16; len as usize];
        match unsafe { CM_Get_Device_ID_ListW(&bus, &mut buf, flags) } {
            CR_SUCCESS => {
                return buf.split_inclusive(|c| *c == 0).filter(|s| s.len() > 1 && s.last() == Some(&0)).map(<[u16]>::to_vec).collect()
            }
            CR_BUFFER_SMALL => continue,
            _ => break,
        }
    }
    Vec::new()
}

/// Liczba odczytanych bajtów, jeśli właściwość istnieje i ma oczekiwany typ.
fn property(dev: u32, key: &DEVPROPKEY, want: DEVPROPTYPE, buf: &mut [u8]) -> Option<usize> {
    let (mut kind, mut size) = (DEVPROPTYPE::default(), buf.len() as u32);
    let r = unsafe { CM_Get_DevNode_PropertyW(dev, key, &mut kind, Some(buf.as_mut_ptr()), &mut size, 0) };
    (r == CR_SUCCESS && kind == want).then_some(size as usize)
}

fn device_name(dev: u32) -> Option<String> {
    let mut buf = [0u8; 512];
    let n = property(dev, &DEVPKEY_NAME, DEVPROP_TYPE_STRING, &mut buf)?;
    let wide: Vec<u16> = buf[..n].chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]])).collect();
    Some(text(&wide))
}

// ---------------------------------------------------------------- teksty

/// "1,2 MB/s", "340 KB/s", "0 KB/s"
pub fn rate(bytes_per_sec: u64) -> String {
    let kb = bytes_per_sec as f64 / 1024.0;
    // Progi po zaokrągleniu, żeby nie wyszło "1000 KB/s" ani "1000 MB/s".
    if kb < 999.5 {
        // Śladowy ruch to też ruch.
        let n = if bytes_per_sec > 0 { kb.round().max(1.0) } else { 0.0 };
        return format!("{n:.0} KB/s");
    }
    let mb = kb / 1024.0;
    if mb < 999.5 {
        format!("{} MB/s", short(mb))
    } else {
        format!("{} GB/s", short(mb / 1024.0))
    }
}

/// "1 Gb/s", "2,5 Gb/s", "100 Mb/s"; pusty napis, gdy nieznana
pub fn speed(bits: u64) -> String {
    let mb = bits as f64 / 1e6;
    if bits == 0 {
        String::new()
    } else if mb < 1.0 {
        format!("{:.0} kb/s", (bits as f64 / 1e3).max(1.0))
    } else if mb < 999.5 {
        format!("{} Mb/s", short(mb).trim_end_matches(",0"))
    } else {
        format!("{} Gb/s", short(mb / 1e3).trim_end_matches(",0"))
    }
}

/// Jedno miejsce po przecinku, a od 100 w górę bez części dziesiętnej.
fn short(v: f64) -> String {
    if v < 99.95 { format!("{v:.1}").replace('.', ",") } else { format!("{v:.0}") }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        assert_eq!(plain_name("Ethernet 3"), "Ethernet");
        assert_eq!(plain_name("Wi-Fi 2"), "Wi-Fi");
        assert_eq!(plain_name("vEthernet (HA-LAN)"), "HA-LAN");
        assert_eq!(plain_name("Biuro 2"), "Biuro 2");
        assert_eq!(vpn_name("Local Area Connection* 4", "Windscribe Windtun420"), "Windscribe");
        assert_eq!(vpn_name("Ethernet 5", "TAP-Windows Adapter V9"), "VPN");
        assert_eq!(vpn_name("dom", "WireGuard Tunnel"), "dom");
        assert!(known_vpn("Realtek Gaming 2.5GbE Family Controller").is_none());
    }

    #[test]
    fn units() {
        assert_eq!([rate(0), rate(348_160), rate(1_258_291)], ["0 KB/s", "340 KB/s", "1,2 MB/s"]);
        assert_eq!([rate(1_023_999), rate(1_048_000_000)], ["1,0 MB/s", "999 MB/s"]);
        assert_eq!([speed(0), speed(100_000_000), speed(1_000_000_000), speed(2_500_000_000)], ["", "100 Mb/s", "1 Gb/s", "2,5 Gb/s"]);
    }
}
