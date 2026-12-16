//! Router telemetry, read without touching configuration: dnsmasq leases
//! (`/tmp/dhcp.leases`), `iw` station dumps, the IPv4 route table and sysfs
//! link counters, and /proc load/memory. Every list is capped so one
//! snapshot stays far below the parent's 16 KiB payload bound.

use std::net::Ipv4Addr;
use std::path::Path;

use serde_json::{json, Value};

pub const MAX_LEASES: usize = 64;
pub const MAX_STATIONS: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Route {
    pub iface: String,
    pub dest: Ipv4Addr,
    pub gateway: Ipv4Addr,
    pub mask: Ipv4Addr,
}

/// `/proc/net/route`: hex fields are little-endian u32 on every Linux arch
/// we target (the kernel prints the in-memory network-order value).
pub fn parse_routes(text: &str) -> Vec<Route> {
    let hex = |s: &str| u32::from_str_radix(s, 16).ok().map(|v| Ipv4Addr::from(v.swap_bytes()));
    text.lines()
        .skip(1)
        .filter_map(|line| {
            let f: Vec<&str> = line.split_whitespace().collect();
            if f.len() < 8 {
                return None;
            }
            Some(Route { iface: f[0].to_string(), dest: hex(f[1])?, gateway: hex(f[2])?, mask: hex(f[7])? })
        })
        .collect()
}

/// The interface whose connected (gateway 0) subnet contains `ip`, longest
/// prefix first.
pub fn iface_for(routes: &[Route], ip: Ipv4Addr) -> Option<&str> {
    routes
        .iter()
        .filter(|r| r.gateway.is_unspecified() && !r.mask.is_unspecified())
        .filter(|r| u32::from(ip) & u32::from(r.mask) == u32::from(r.dest))
        .max_by_key(|r| u32::from(r.mask).count_ones())
        .map(|r| r.iface.as_str())
}

/// dnsmasq lease lines: `<expiry> <mac> <ip> <hostname|*> <client-id|*>`.
pub fn parse_leases(text: &str, routes: &[Route], now: u64) -> Vec<Value> {
    text.lines()
        .filter_map(|line| {
            let f: Vec<&str> = line.split_whitespace().collect();
            if f.len() < 4 {
                return None;
            }
            let expiry: u64 = f[0].parse().ok()?;
            let ip: Ipv4Addr = f[2].parse().ok()?;
            let host = (f[3] != "*").then_some(f[3]);
            Some(json!({
                "mac": f[1], "ip": f[2], "host": host,
                "iface": iface_for(routes, ip),
                // 0 = infinite lease.
                "expires_in": if expiry == 0 { None } else { Some(expiry.saturating_sub(now)) },
            }))
        })
        .take(MAX_LEASES)
        .collect()
}

/// `iw dev`: the `Interface <name>` lines.
pub fn parse_iw_interfaces(text: &str) -> Vec<String> {
    text.lines().filter_map(|l| l.trim().strip_prefix("Interface ")).map(|s| s.trim().to_string()).collect()
}

/// `iw dev <if> station dump`: one object per `Station <mac>` block.
pub fn parse_station_dump(text: &str, iface: &str) -> Vec<Value> {
    let mut out = Vec::new();
    let mut cur: Option<serde_json::Map<String, Value>> = None;
    let first_num = |v: &str| v.split_whitespace().next().and_then(|n| n.parse::<i64>().ok());
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("Station ") {
            out.extend(cur.take().map(Value::Object));
            let mac = rest.split_whitespace().next().unwrap_or("");
            let mut m = serde_json::Map::new();
            m.insert("mac".into(), json!(mac));
            m.insert("iface".into(), json!(iface));
            cur = Some(m);
            continue;
        }
        let (Some(m), Some((k, v))) = (cur.as_mut(), line.trim().split_once(':')) else { continue };
        let v = v.trim();
        let key = match k.trim() {
            "signal" => "signal_dbm",
            "signal avg" => "signal_avg_dbm",
            "inactive time" => "inactive_ms",
            "connected time" => "connected_s",
            "rx bytes" => "rx_bytes",
            "tx bytes" => "tx_bytes",
            "tx retries" => "tx_retries",
            "tx failed" => "tx_failed",
            "tx bitrate" | "rx bitrate" => {
                let name = if k.trim() == "tx bitrate" { "tx_mbps" } else { "rx_mbps" };
                if let Some(rate) = v.split_whitespace().next().and_then(|n| n.parse::<f64>().ok()) {
                    m.insert(name.into(), json!(rate));
                }
                continue;
            }
            _ => continue,
        };
        if let Some(n) = first_num(v) {
            m.insert(key.into(), json!(n));
        }
    }
    out.extend(cur.map(Value::Object));
    out
}

fn read(path: impl AsRef<Path>) -> Option<String> {
    std::fs::read_to_string(path).ok()
}

fn sys_net(iface: &str, leaf: &str) -> Option<String> {
    read(format!("/sys/class/net/{iface}/{leaf}")).map(|s| s.trim().to_string())
}

fn uplink(routes: &[Route]) -> Value {
    let Some(def) = routes.iter().find(|r| r.dest.is_unspecified() && r.mask.is_unspecified()) else {
        return json!({"default_route": false});
    };
    let num = |leaf: &str| sys_net(&def.iface, leaf).and_then(|s| s.parse::<u64>().ok());
    json!({
        "default_route": true,
        "iface": def.iface,
        "gateway": def.gateway.to_string(),
        "operstate": sys_net(&def.iface, "operstate"),
        "carrier": num("carrier").map(|c| c == 1),
        "rx_bytes": num("statistics/rx_bytes"),
        "tx_bytes": num("statistics/tx_bytes"),
    })
}

fn stations(iw: &str) -> Value {
    let run = |args: &[&str]| -> Result<String, String> {
        let out = std::process::Command::new(iw).args(args).output().map_err(|e| format!("{iw}: {e}"))?;
        if !out.status.success() {
            return Err(format!("{iw} {}: {}", args.join(" "), String::from_utf8_lossy(&out.stderr).trim()));
        }
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    };
    let ifaces = match run(&["dev"]) {
        Ok(t) => parse_iw_interfaces(&t),
        Err(e) => return json!({"error": e}),
    };
    let mut all = Vec::new();
    let mut per_iface = serde_json::Map::new();
    for iface in &ifaces {
        match run(&["dev", iface, "station", "dump"]) {
            Ok(t) => {
                let s = parse_station_dump(&t, iface);
                per_iface.insert(iface.clone(), json!(s.len()));
                all.extend(s);
            }
            Err(e) => {
                per_iface.insert(iface.clone(), json!({"error": e}));
            }
        }
    }
    let total = all.len();
    all.truncate(MAX_STATIONS);
    json!({"count": total, "per_iface": per_iface, "stations": all})
}

fn system() -> Value {
    let uptime = read("/proc/uptime").and_then(|s| s.split_whitespace().next()?.parse::<f64>().ok());
    let load: Option<Vec<f64>> =
        read("/proc/loadavg").map(|s| s.split_whitespace().take(3).filter_map(|n| n.parse().ok()).collect());
    let meminfo = read("/proc/meminfo").unwrap_or_default();
    let mem = |key: &str| {
        meminfo.lines().find_map(|l| l.strip_prefix(key)?.split_whitespace().next()?.parse::<u64>().ok())
    };
    json!({"uptime_s": uptime, "load": load, "mem_total_kb": mem("MemTotal:"), "mem_available_kb": mem("MemAvailable:")})
}

/// Shrink `snap` until `encode(snap)` is at most `limit` bytes: halve the
/// station list, then the lease list, marking `truncated`. Returns the bytes.
pub fn fit(snap: &mut Value, limit: usize, encode: impl Fn(&Value) -> Vec<u8>) -> Option<Vec<u8>> {
    for _ in 0..16 {
        let bytes = encode(snap);
        if bytes.len() <= limit {
            return Some(bytes);
        }
        snap["truncated"] = json!(true);
        let shrink = |list: Option<&mut Vec<Value>>| match list {
            Some(l) if !l.is_empty() => { l.truncate(l.len() / 2); true }
            _ => false,
        };
        if !shrink(snap.pointer_mut("/wifi/stations").and_then(Value::as_array_mut))
            && !shrink(snap.pointer_mut("/dhcp_leases").and_then(Value::as_array_mut))
        {
            return None;
        }
    }
    None
}

/// One snapshot. `leases` is the dnsmasq file, `iw` the binary to run.
pub fn snapshot(leases: &Path, iw: &str, now: u64) -> Value {
    let routes = read("/proc/net/route").map(|t| parse_routes(&t)).unwrap_or_default();
    let lease_list = match read(leases) {
        Some(t) => json!(parse_leases(&t, &routes, now)),
        None => json!({"error": format!("{} unreadable", leases.display())}),
    };
    json!({
        "type": "router_telemetry",
        "v": 1,
        "ts": now,
        "agent": concat!("weftos-router-leaf/", env!("CARGO_PKG_VERSION")),
        "system": system(),
        "uplink": uplink(&routes),
        "dhcp_leases": lease_list,
        "wifi": stations(iw),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROUTES: &str = "Iface\tDestination\tGateway \tFlags\tRefCnt\tUse\tMetric\tMask\t\tMTU\tWindow\tIRTT\n\
        wan\t00000000\t010AA8C0\t0003\t0\t0\t0\t00000000\t0\t0\t0\n\
        wan\t000AA8C0\t00000000\t0001\t0\t0\t0\t00FFFFFF\t0\t0\t0\n\
        br-lan\t0001A8C0\t00000000\t0001\t0\t0\t0\t00FFFFFF\t0\t0\t0\n\
        br-iot\t0014A8C0\t00000000\t0001\t0\t0\t0\t00FFFFFF\t0\t0\t0\n";

    #[test]
    fn routes_parse_and_leases_map_to_their_subnet() {
        let routes = parse_routes(ROUTES);
        assert_eq!(routes.len(), 4);
        assert_eq!(routes[0].gateway, Ipv4Addr::new(192, 168, 10, 1));
        assert_eq!(routes[2].dest, Ipv4Addr::new(192, 168, 1, 0));
        assert_eq!(iface_for(&routes, Ipv4Addr::new(192, 168, 20, 7)), Some("br-iot"));
        assert_eq!(iface_for(&routes, Ipv4Addr::new(10, 0, 0, 1)), None);
        let leases = "1000 aa:bb:cc:dd:ee:01 192.168.1.10 laptop 01:aa\n\
                      0 aa:bb:cc:dd:ee:02 192.168.20.5 * *\n\
                      garbage line\n";
        let v = parse_leases(leases, &routes, 400);
        assert_eq!(v.len(), 2);
        assert_eq!(v[0]["iface"], "br-lan");
        assert_eq!(v[0]["expires_in"], 600);
        assert_eq!(v[1]["host"], Value::Null);
        assert_eq!(v[1]["iface"], "br-iot");
        assert_eq!(v[1]["expires_in"], Value::Null);
        assert!(uplink(&routes)["default_route"].as_bool().unwrap());
    }

    #[test]
    fn iw_station_dump_parses_per_station() {
        let dev = "phy#1\n\tInterface phy1-ap0\n\t\tifindex 9\nphy#0\n\tInterface phy0-ap0\n";
        assert_eq!(parse_iw_interfaces(dev), vec!["phy1-ap0", "phy0-ap0"]);
        let dump = "Station 24:0a:c4:00:00:01 (on phy0-ap0)\n\tinactive time:\t120 ms\n\trx bytes:\t5000\n\
            \ttx bytes:\t7000\n\ttx retries:\t3\n\ttx failed:\t0\n\tsignal:  \t-52 [-55, -54] dBm\n\
            \tsignal avg:\t-53 [-56, -55] dBm\n\ttx bitrate:\t72.2 MBit/s MCS 7 short GI\n\
            \trx bitrate:\t65.0 MBit/s MCS 6\n\tconnected time:\t3600 seconds\n\
            Station 24:0a:c4:00:00:02 (on phy0-ap0)\n\tsignal:  \t-71 dBm\n";
        let s = parse_station_dump(dump, "phy0-ap0");
        assert_eq!(s.len(), 2);
        assert_eq!(s[0]["mac"], "24:0a:c4:00:00:01");
        assert_eq!(s[0]["signal_dbm"], -52);
        assert_eq!(s[0]["signal_avg_dbm"], -53);
        assert_eq!(s[0]["inactive_ms"], 120);
        assert_eq!(s[0]["connected_s"], 3600);
        assert_eq!(s[0]["tx_mbps"], 72.2);
        assert_eq!(s[1]["signal_dbm"], -71);
        assert_eq!(s[1]["iface"], "phy0-ap0");
    }

    #[test]
    fn a_full_snapshot_fits_the_parent_payload_bound() {
        let routes = parse_routes(ROUTES);
        let leases: String = (0..200).map(|i| format!("0 aa:bb:cc:dd:{:02x}:{:02x} 192.168.1.{} host-name-{i} *\n", i / 256, i % 256, i % 250)).collect();
        let station = "Station 24:0a:c4:00:00:01 (on phy0-ap0)\n\tsignal:  \t-52 dBm\n\tinactive time:\t1 ms\n\
            \trx bytes:\t1\n\ttx bytes:\t1\n\ttx bitrate:\t72.2 MBit/s\n\trx bitrate:\t72.2 MBit/s\n\tconnected time:\t1 seconds\n";
        let stations: Vec<Value> = parse_station_dump(&station.repeat(MAX_STATIONS), "phy0-ap0");
        let mut v = json!({"dhcp_leases": parse_leases(&leases, &routes, 0), "wifi": {"stations": stations}, "uplink": uplink(&routes)});
        assert_eq!(v["dhcp_leases"].as_array().unwrap().len(), MAX_LEASES);
        let encode = |v: &Value| crate::envelope::publish(&"a".repeat(32), "mesh.leaf.x.input", 1, 0, v);
        assert!(encode(&v).len() > 16 * 1024, "fixture should start over the bound");
        let bytes = fit(&mut v, 16 * 1024, encode).expect("fits");
        assert!(bytes.len() <= 16 * 1024, "snapshot is {} bytes", bytes.len());
        assert_eq!(v["truncated"], true);
        assert!(!v["dhcp_leases"].as_array().unwrap().is_empty());
    }
}
