//! Shared offline fixtures: an 8G-shaped sysfs and Prometheus, and a mock control plane.
#![allow(dead_code, reason = "each test binary uses a subset")]

use std::collections::BTreeMap;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::os::unix::fs::symlink;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::thread;

use weftos_dash_reporter::prom::{Sample, Source};

pub const T: f64 = 1_795_644_530.123;

/// 8G at 5:08 PM ET 25 Nov: (AIP index, bus, NUMA, module_id, serial).
pub const CARDS: [(u32, &str, u32, u32, &str); 8] = [
    (0, "0000:19:00.0", 0, 2, "AN51002261"),
    (1, "0000:b3:00.0", 1, 6, "AN51002353"),
    (2, "0000:1a:00.0", 0, 3, "AN51002351"),
    (3, "0000:43:00.0", 0, 0, "AO02011132"),
    (4, "0000:cc:00.0", 1, 4, "AN51002220"),
    (5, "0000:44:00.0", 0, 1, "AN51002278"),
    (6, "0000:cd:00.0", 1, 5, "AO02011218"),
    (7, "0000:b4:00.0", 1, 7, "AO05030907"),
];

pub fn fake_sysfs(root: &Path) {
    for (idx, bdf, numa, module, _) in CARDS {
        let dev = root.join("devices").join(bdf);
        fs::create_dir_all(&dev).expect("mkdir dev");
        fs::write(dev.join("numa_node"), format!("{numa}\n")).expect("numa");
        fs::write(dev.join("module_id"), format!("{module}\n")).expect("module");
        let a = root.join("class").join(format!("accel{idx}"));
        fs::create_dir_all(&a).expect("mkdir accel");
        symlink(&dev, a.join("device")).expect("link");
    }
}

pub fn labels(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect()
}

/// Answers like 8G's Prometheus, honouring the `bus_id=~` / `!~` filters the registry renders.
pub struct Fake8g {
    /// Queries containing this substring fail.
    pub fail: &'static str,
    /// Extra idle-CPU series (to make a tick big).
    pub cpus: usize,
}

/// Honours the rendered `bus_id=~"a|b"` / `bus_id!~"a|b"` alternation as written
/// (`^$`, the no-buses pattern, matches no card).
fn card_series(metric: &str, q: &str, v: f64) -> Vec<Sample> {
    let filter = [("bus_id!~\"", true), ("bus_id=~\"", false)]
        .iter()
        .find_map(|(p, negate)| {
            q.split_once(p).map(|(_, rest)| {
                (
                    *negate,
                    rest.split('"').next().unwrap_or_default().to_owned(),
                )
            })
        });
    CARDS
        .iter()
        .filter(|c| match &filter {
            None => true,
            Some((negate, alt)) => {
                alt.split('|').any(|o| o == c.1.replace('.', "\\\\.")) != *negate
            }
        })
        .map(|(idx, bdf, numa, module, serial)| Sample {
            labels: labels(&[
                ("__name__", metric),
                ("bus_id", bdf),
                ("index", &idx.to_string()),
                ("module_id", &module.to_string()),
                ("numa", &numa.to_string()),
                ("socket", &numa.to_string()),
                ("serial", serial),
                ("name", "HL-225"),
                ("host", "vsrgrp"),
                ("site", "8g"),
                ("instance", "127.0.0.1:9100"),
                ("job", "node"),
            ]),
            t: T,
            v,
        })
        .collect()
}

impl Source for Fake8g {
    async fn query(&self, q: &str) -> Result<Vec<Sample>, String> {
        if !self.fail.is_empty() && q.contains(self.fail) {
            return Err("prometheus unreachable: timed out".into());
        }
        let metric = q.split(['{', '(']).next().unwrap_or_default();
        Ok(match metric {
            "hl_utilization_percent"
            | "hl_memory_used_bytes"
            | "hl_power_watts"
            | "hl_temperature_celsius"
            | "hl_memory_total_bytes"
            | "hl_memory_utilization_percent"
            | "hl_card_info"
            | "hl_smi_up" => card_series(metric, q, 13.0),
            "node_cpu_seconds_total" => (0..self.cpus)
                .map(|c| Sample {
                    labels: labels(&[
                        ("cpu", &c.to_string()),
                        ("mode", "idle"),
                        ("host", "vsrgrp"),
                    ]),
                    t: T,
                    v: 1.0e6,
                })
                .collect(),
            "count" => vec![Sample {
                labels: BTreeMap::new(),
                t: T,
                v: self.cpus as f64,
            }],
            "node_memory_SwapFree_bytes" => vec![Sample {
                labels: labels(&[("host", "vsrgrp")]),
                t: T,
                v: 73_927_294_976.0,
            }],
            "DRAM_Reads" => ["0", "1"]
                .iter()
                .map(|s| Sample {
                    labels: labels(&[("socket", s), ("source", "uncore"), ("job", "pcm")]),
                    t: T,
                    v: 3.4e14,
                })
                .collect(),
            "bench_run_info" => vec![Sample {
                labels: labels(&[
                    ("owner", "matt"),
                    ("run_id", "run8-nextfp8-tp2-filebkt-20261125T220339Z"),
                    ("served_name", "qwen3-coder-next-fp8"),
                    ("tp", "2"),
                    ("cards", "6,7"),
                    ("warmup", "false"),
                    ("state", "running"),
                    ("host", "vsrgrp"),
                    ("le", "should-not-pass"),
                ]),
                t: T,
                v: 1.0,
            }],
            "up" => vec![Sample {
                labels: labels(&[
                    ("job", "vllm"),
                    ("instance", "127.0.0.1:8201"),
                    ("owner", "josh"),
                ]),
                t: T,
                v: f64::NAN,
            }],
            _ => Vec::new(),
        })
    }
}

pub type Route = dyn Fn(&str, &str) -> (u16, String) + Send + Sync;

/// A one-request-per-connection HTTP/1.1 mock; records `(path, body)`.
pub struct Mock {
    pub url: String,
    /// `(path, body, Authorization header)` per request.
    pub seen: Arc<Mutex<Vec<(String, String, String)>>>,
}

pub fn mock(route: Box<Route>) -> Mock {
    let l = TcpListener::bind("127.0.0.1:0").expect("bind");
    let url = format!("http://{}", l.local_addr().expect("addr"));
    let seen = Arc::new(Mutex::new(Vec::new()));
    let rec = seen.clone();
    thread::spawn(move || {
        for conn in l.incoming() {
            let Ok(mut s) = conn else { continue };
            let mut r = BufReader::new(s.try_clone().expect("clone"));
            let mut line = String::new();
            if r.read_line(&mut line).is_err() {
                continue;
            }
            let path = line
                .split_whitespace()
                .nth(1)
                .unwrap_or_default()
                .to_owned();
            let mut len = 0usize;
            let mut auth = String::new();
            loop {
                let mut h = String::new();
                if r.read_line(&mut h).unwrap_or(0) == 0 || h == "\r\n" {
                    break;
                }
                if h.to_ascii_lowercase().starts_with("authorization:") {
                    auth = h["authorization:".len()..].trim().to_owned();
                }
                if let Some(v) = h.to_ascii_lowercase().strip_prefix("content-length:") {
                    len = v.trim().parse().unwrap_or(0);
                }
            }
            let mut body = vec![0u8; len];
            let _ = r.read_exact(&mut body);
            let body = String::from_utf8_lossy(&body).into_owned();
            let (status, answer) = route(&path, &body);
            rec.lock().expect("lock").push((path, body, auth));
            let _ = write!(
                s,
                "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{answer}",
                answer.len()
            );
        }
    });
    Mock { url, seen }
}
