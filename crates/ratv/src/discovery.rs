//! Zero-dependency mDNS discovery for Apple TV `_companion-link._tcp.local`
//! and `_airplay._tcp.local` services.
//!
//! Needed in particular because tvOS assigns Companion Link an ephemeral TCP
//! port on every reboot (typically 49152–65535), advertised via mDNS SRV.

use std::collections::BTreeMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use socket2::{Domain, Protocol, Socket, Type};
use tokio::net::UdpSocket;

const MDNS_ADDR: Ipv4Addr = Ipv4Addr::new(224, 0, 0, 251);
const MDNS_PORT: u16 = 5353;

/// Errors returned during LAN mDNS discovery.
#[derive(Debug, thiserror::Error)]
pub enum DiscoveryError {
    /// Failed to create, bind, or read from the mDNS UDP socket.
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

/// Convenience result alias for discovery operations.
pub type Result<T> = std::result::Result<T, DiscoveryError>;

/// Discovered Apple TV service endpoints from LAN mDNS.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoveredAtv {
    /// Human-readable Bonjour instance name (e.g. `"Living Room"`), with its
    /// original capitalization.
    pub name: String,
    /// Advertised `.local` hostname (lowercased).
    pub host: String,
    /// Resolved IPv4 address from mDNS A records, if observed.
    pub ip: Option<IpAddr>,
    /// Apple hardware model identifier from the AirPlay `model` TXT record,
    /// falling back to the Companion `rpMd` TXT record.
    pub model: Option<String>,
    /// Ephemeral Companion Link TCP port (`_companion-link._tcp.local`).
    pub companion_port: Option<u16>,
    /// AirPlay 2 TCP port (`_airplay._tcp.local`, typically 7000).
    pub airplay_port: Option<u16>,
    /// Stable device identifier (MAC address, e.g. `"AA:BB:CC:DD:EE:FF"`) from
    /// the AirPlay `deviceid` TXT record.
    ///
    /// `None` when the device's AirPlay service was not observed. The
    /// Companion `rpBA` TXT record is deliberately not used because tvOS
    /// rotates it.
    pub device_id: Option<String>,
}

fn encode_dns_name(name: &str) -> Vec<u8> {
    let mut out = Vec::new();
    for label in name.trim_end_matches('.').split('.') {
        out.push(label.len() as u8);
        out.extend_from_slice(label.as_bytes());
    }
    out.push(0);
    out
}

fn build_ptr_query(service: &str, unicast_response: bool) -> Vec<u8> {
    let mut pkt = Vec::with_capacity(64);
    pkt.extend_from_slice(&0u16.to_be_bytes()); // txid
    pkt.extend_from_slice(&0u16.to_be_bytes()); // flags
    pkt.extend_from_slice(&1u16.to_be_bytes()); // qdcount
    pkt.extend_from_slice(&0u16.to_be_bytes()); // ancount
    pkt.extend_from_slice(&0u16.to_be_bytes()); // nscount
    pkt.extend_from_slice(&0u16.to_be_bytes()); // arcount
    pkt.extend_from_slice(&encode_dns_name(service));
    pkt.extend_from_slice(&12u16.to_be_bytes()); // QTYPE = PTR
    let qclass: u16 = if unicast_response { 0x8001 } else { 0x0001 };
    pkt.extend_from_slice(&qclass.to_be_bytes());
    pkt
}

fn read_dns_name(pkt: &[u8], mut pos: usize) -> Option<(String, usize)> {
    let mut labels = Vec::new();
    let mut jumped = false;
    let mut end_pos = pos;
    let mut hops = 0;

    loop {
        if pos >= pkt.len() || hops > 32 {
            return None;
        }
        let len = pkt[pos];
        if len == 0 {
            if !jumped {
                end_pos = pos + 1;
            }
            break;
        }
        if (len & 0xC0) == 0xC0 {
            if pos + 1 >= pkt.len() {
                return None;
            }
            let ptr = usize::from(((len & 0x3F) as u16) << 8 | u16::from(pkt[pos + 1]));
            if !jumped {
                end_pos = pos + 2;
                jumped = true;
            }
            pos = ptr;
            hops += 1;
            continue;
        }
        let start = pos + 1;
        let stop = start + usize::from(len);
        if stop > pkt.len() {
            return None;
        }
        labels.push(String::from_utf8_lossy(&pkt[start..stop]).into_owned());
        pos = stop;
    }

    Some((labels.join("."), end_pos))
}

#[derive(Debug)]
struct SrvRecord {
    /// Service instance name with its original capitalization.
    instance: String,
    /// Lowercased target hostname.
    target: String,
    port: u16,
}

#[derive(Debug, Default)]
struct RawMdnsRecords {
    /// SRV records keyed by lowercased service instance name.
    srv: BTreeMap<String, SrvRecord>,
    txt: BTreeMap<String, BTreeMap<String, String>>,
    a: BTreeMap<String, Ipv4Addr>,
}

fn parse_mdns_packet(pkt: &[u8], out: &mut RawMdnsRecords) {
    if pkt.len() < 12 {
        return;
    }
    let qdcount = u16::from_be_bytes([pkt[4], pkt[5]]);
    let ancount = u16::from_be_bytes([pkt[6], pkt[7]]);
    let nscount = u16::from_be_bytes([pkt[8], pkt[9]]);
    let arcount = u16::from_be_bytes([pkt[10], pkt[11]]);
    let mut pos = 12usize;

    for _ in 0..qdcount {
        let Some((_, next)) = read_dns_name(pkt, pos) else {
            return;
        };
        if next + 4 > pkt.len() {
            return;
        }
        pos = next + 4;
    }

    let total_rrs = usize::from(ancount) + usize::from(nscount) + usize::from(arcount);
    for _ in 0..total_rrs {
        let Some((name, next)) = read_dns_name(pkt, pos) else {
            return;
        };
        if next + 10 > pkt.len() {
            return;
        }
        let rtype = u16::from_be_bytes([pkt[next], pkt[next + 1]]);
        let rdlen = usize::from(u16::from_be_bytes([pkt[next + 8], pkt[next + 9]]));
        let rdata_start = next + 10;
        let rdata_end = rdata_start + rdlen;
        if rdata_end > pkt.len() {
            return;
        }
        let rdata = &pkt[rdata_start..rdata_end];
        let name_lower = name.to_ascii_lowercase();

        match rtype {
            1 if rdlen == 4 => {
                let ip = Ipv4Addr::new(rdata[0], rdata[1], rdata[2], rdata[3]);
                out.a.insert(name_lower, ip);
            }
            16 => {
                let mut tpos = 0;
                let entry = out.txt.entry(name_lower).or_default();
                while tpos < rdata.len() {
                    let l = usize::from(rdata[tpos]);
                    tpos += 1;
                    if tpos + l > rdata.len() {
                        break;
                    }
                    let kv = String::from_utf8_lossy(&rdata[tpos..tpos + l]);
                    if let Some((k, v)) = kv.split_once('=') {
                        entry.insert(k.to_string(), v.to_string());
                    }
                    tpos += l;
                }
            }
            33 if rdlen >= 6 => {
                let port = u16::from_be_bytes([rdata[4], rdata[5]]);
                if let Some((target, _)) = read_dns_name(pkt, rdata_start + 6) {
                    let instance = name.split("._").next().unwrap_or(&name).to_string();
                    out.srv.insert(
                        name_lower,
                        SrvRecord {
                            instance,
                            target: target.to_ascii_lowercase(),
                            port,
                        },
                    );
                }
            }
            _ => {}
        }

        pos = rdata_end;
    }
}

fn open_mdns_socket() -> Result<(UdpSocket, bool)> {
    // Prefer binding UDP 5353 with SO_REUSEADDR + SO_REUSEPORT so we receive
    // multicast replies even when a host firewall drops unsolicited ephemeral UDP.
    let try_5353 = (|| -> Result<UdpSocket> {
        let sock = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
        sock.set_reuse_address(true)?;
        #[cfg(unix)]
        sock.set_reuse_port(true)?;
        sock.set_nonblocking(true)?;
        sock.bind(&SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, MDNS_PORT).into())?;
        let _ = sock.join_multicast_v4(&MDNS_ADDR, &Ipv4Addr::UNSPECIFIED);
        let std_sock: std::net::UdpSocket = sock.into();
        Ok(UdpSocket::from_std(std_sock)?)
    })();

    if let Ok(sock) = try_5353 {
        return Ok((sock, true));
    }

    let sock = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
    sock.set_nonblocking(true)?;
    sock.bind(&SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 0).into())?;
    let std_sock: std::net::UdpSocket = sock.into();
    Ok((UdpSocket::from_std(std_sock)?, false))
}

const COMPANION_SUFFIX: &str = "._companion-link._tcp.local";
const AIRPLAY_SUFFIX: &str = "._airplay._tcp.local";

/// Merge raw SRV/TXT/A records into one [`DiscoveredAtv`] per target host.
fn merge_records(records: &RawMdnsRecords) -> Vec<DiscoveredAtv> {
    let mut by_host: BTreeMap<String, DiscoveredAtv> = BTreeMap::new();
    for (svc_name, srv) in &records.srv {
        let is_companion = svc_name.ends_with(COMPANION_SUFFIX);
        let is_airplay = svc_name.ends_with(AIRPLAY_SUFFIX);
        if !is_companion && !is_airplay {
            continue;
        }
        let entry = by_host
            .entry(srv.target.clone())
            .or_insert_with(|| DiscoveredAtv {
                name: srv.instance.clone(),
                host: srv.target.clone(),
                ..Default::default()
            });
        if entry.ip.is_none() {
            entry.ip = records.a.get(&srv.target).copied().map(IpAddr::V4);
        }
        let txt = records.txt.get(svc_name);
        if is_companion {
            entry.companion_port = Some(srv.port);
            if entry.model.is_none() {
                entry.model = txt.and_then(|t| t.get("rpMd")).cloned();
            }
        }
        if is_airplay {
            entry.airplay_port = Some(srv.port);
            // AirPlay names the device the way the user configured it; prefer it.
            entry.name = srv.instance.clone();
            if let Some(model) = txt.and_then(|t| t.get("model")) {
                entry.model = Some(model.clone());
            }
            if let Some(id) = txt.and_then(|t| t.get("deviceid")) {
                entry.device_id = Some(id.to_ascii_uppercase());
            }
        }
    }
    by_host.into_values().collect()
}

/// Browse for up to `timeout`, calling `done` with the merged devices after
/// every received packet; stop early once `done` returns `true`.
async fn browse(
    timeout: Duration,
    mut done: impl FnMut(&[DiscoveredAtv]) -> bool,
) -> Result<Vec<DiscoveredAtv>> {
    let (sock, bound_5353) = open_mdns_socket()?;
    let target = SocketAddr::V4(SocketAddrV4::new(MDNS_ADDR, MDNS_PORT));

    // When bound to 5353, request multicast (QM); on ephemeral port, request unicast (QU).
    let qu = !bound_5353;
    let queries: Vec<Vec<u8>> = ["_companion-link._tcp.local", "_airplay._tcp.local"]
        .into_iter()
        .map(|svc| build_ptr_query(svc, qu))
        .collect();

    let mut records = RawMdnsRecords::default();
    let start = Instant::now();
    let deadline = start + timeout;
    let mut buf = [0u8; 4096];
    // Query at 0s, 1s, 3s, 7s, ...: UDP queries get lost, and sleeping devices
    // (or their Bonjour sleep proxy) may miss the first one.
    let mut next_query = start;
    let mut query_gap = Duration::from_secs(1);

    loop {
        let now = Instant::now();
        if now >= deadline {
            break;
        }
        if now >= next_query {
            for pkt in &queries {
                let _ = sock.send_to(pkt, target).await;
            }
            next_query = now + query_gap;
            query_gap *= 2;
        }
        let wait = deadline
            .min(next_query)
            .saturating_duration_since(Instant::now());
        match tokio::time::timeout(wait, sock.recv_from(&mut buf)).await {
            Ok(Ok((n, _src))) => {
                parse_mdns_packet(&buf[..n], &mut records);
                if done(&merge_records(&records)) {
                    break;
                }
            }
            Ok(Err(_)) => break,
            Err(_) => {}
        }
    }

    Ok(merge_records(&records))
}

/// Discover Apple TVs on the LAN via mDNS (`_companion-link._tcp.local` and
/// `_airplay._tcp.local`), listening for the full `timeout`.
pub async fn discover(timeout: Duration) -> Result<Vec<DiscoveredAtv>> {
    browse(timeout, |_| false).await
}

/// Browse mDNS until a device satisfies `predicate`, returning it as soon as
/// it does, or `None` once `timeout` elapses.
///
/// mDNS records arrive incrementally, so `predicate` sees partially resolved
/// devices and should check every field the caller needs:
///
/// ```no_run
/// # async fn f() -> ratv::discovery::Result<()> {
/// use std::time::Duration;
///
/// let tv = ratv::discovery::discover_first(Duration::from_secs(3), |d| {
///     d.device_id.as_deref() == Some("AA:BB:CC:DD:EE:FF")
///         && d.ip.is_some()
///         && d.companion_port.is_some()
/// })
/// .await?;
/// # Ok(())
/// # }
/// ```
pub async fn discover_first(
    timeout: Duration,
    mut predicate: impl FnMut(&DiscoveredAtv) -> bool,
) -> Result<Option<DiscoveredAtv>> {
    let mut found = None;
    browse(timeout, |devices| {
        found = devices.iter().find(|d| predicate(d)).cloned();
        found.is_some()
    })
    .await?;
    Ok(found)
}

/// Resolve the current ephemeral Companion Link TCP port for a given Apple TV IP,
/// returning as soon as it is observed.
pub async fn resolve_companion_port(ip: IpAddr, timeout: Duration) -> Result<Option<u16>> {
    let device =
        discover_first(timeout, |d| d.ip == Some(ip) && d.companion_port.is_some()).await?;
    Ok(device.and_then(|d| d.companion_port))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_dns_name_and_ptr_query() {
        let pkt = build_ptr_query("_companion-link._tcp.local", true);
        let (name, end) = read_dns_name(&pkt, 12).unwrap();
        assert_eq!(name, "_companion-link._tcp.local");
        assert_eq!(&pkt[end..end + 2], &12u16.to_be_bytes());
        assert_eq!(&pkt[end + 2..end + 4], &0x8001u16.to_be_bytes());
    }

    fn txt(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect()
    }

    fn records() -> RawMdnsRecords {
        let mut r = RawMdnsRecords::default();
        for (svc, port) in [
            ("living room._airplay._tcp.local", 7000),
            ("living room._companion-link._tcp.local", 49153),
        ] {
            r.srv.insert(
                svc.into(),
                SrvRecord {
                    instance: "Living Room".into(),
                    target: "living-room.local".into(),
                    port,
                },
            );
        }
        r.txt.insert(
            "living room._airplay._tcp.local".into(),
            txt(&[("deviceid", "aa:bb:cc:dd:ee:ff"), ("model", "AppleTV14,1")]),
        );
        r.txt.insert(
            "living room._companion-link._tcp.local".into(),
            txt(&[("rpBA", "11:22:33:44:55:66"), ("rpMd", "AppleTV-companion")]),
        );
        r.a.insert("living-room.local".into(), Ipv4Addr::new(192, 0, 2, 10));
        r
    }

    #[test]
    fn merge_prefers_stable_airplay_identity() {
        let devices = merge_records(&records());
        assert_eq!(
            devices,
            vec![DiscoveredAtv {
                name: "Living Room".into(),
                host: "living-room.local".into(),
                ip: Some(IpAddr::V4(Ipv4Addr::new(192, 0, 2, 10))),
                model: Some("AppleTV14,1".into()),
                companion_port: Some(49153),
                airplay_port: Some(7000),
                device_id: Some("AA:BB:CC:DD:EE:FF".into()),
            }]
        );
    }

    #[test]
    fn merge_companion_only_has_no_device_id() {
        let mut r = records();
        r.srv.remove("living room._airplay._tcp.local");
        let devices = merge_records(&r);
        assert_eq!(devices.len(), 1);
        assert_eq!(devices[0].device_id, None);
        assert_eq!(devices[0].model.as_deref(), Some("AppleTV-companion"));
        assert_eq!(devices[0].airplay_port, None);
    }
}
