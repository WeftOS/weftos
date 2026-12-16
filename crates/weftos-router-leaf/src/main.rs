//! `weftos-router-leaf` — ADR-103 certified leaf for an OpenWrt router.
//!
//! Publishes signed router telemetry (DHCP leases, Wi-Fi stations, uplink)
//! to its parent with the same protocol as the ESP32 leaf: UDP discovery on
//! 9490, then CBOR `SignedPublish` frames over TCP with a durable journal.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use weftos_router_leaf::{envelope, identity::{unix_now, Identity}, journal::{Enqueued, Journal}, link, telemetry};

const USAGE: &str = "\
weftos-router-leaf — certified WeftOS leaf for an OpenWrt router

USAGE:
    weftos-router-leaf [OPTIONS]

OPTIONS:
    --key <path>           leaf Ed25519 seed, raw 32 bytes   [default: /etc/weftos/leaf.key]
    --cert <path>          parent-issued CBOR certificate     [default: /etc/weftos/leaf.cert]
    --journal <path>       durable outbound journal; keep it on persistent
                           storage or the parent's sequence floor is lost
                                                              [default: /etc/weftos/journal.cbor]
    --parent-hint <ip:port> probe this discovery endpoint before broadcast
    --interval <secs>      telemetry period, 30..=86400        [default: 300]
    --leases <path>        dnsmasq lease file                  [default: /tmp/dhcp.leases]
    --iw <path>            iw binary                            [default: iw]
    --once                 probe for the parent once, report, and exit
                           (exit 0 parent found, 2 none found); without an
                           identity it probes with a throwaway id
    --print-telemetry      print one telemetry snapshot as JSON and exit
    -h, --help             print this help
    -V, --version          print the version
";

struct Args {
    key: PathBuf,
    cert: PathBuf,
    journal: PathBuf,
    hint: Option<SocketAddr>,
    interval: u64,
    leases: PathBuf,
    iw: String,
    once: bool,
    print: bool,
}

enum Cli {
    Run(Args),
    Exit(&'static str),
}

fn parse(mut it: impl Iterator<Item = String>) -> Result<Cli, String> {
    let mut a = Args {
        key: "/etc/weftos/leaf.key".into(),
        cert: "/etc/weftos/leaf.cert".into(),
        journal: "/etc/weftos/journal.cbor".into(),
        hint: None,
        interval: 300,
        leases: "/tmp/dhcp.leases".into(),
        iw: "iw".into(),
        once: false,
        print: false,
    };
    while let Some(flag) = it.next() {
        let mut value = || it.next().ok_or_else(|| format!("{flag} needs a value"));
        match flag.as_str() {
            "-h" | "--help" => return Ok(Cli::Exit(USAGE)),
            "-V" | "--version" => return Ok(Cli::Exit(concat!("weftos-router-leaf ", env!("CARGO_PKG_VERSION"), "\n"))),
            "--key" => a.key = value()?.into(),
            "--cert" => a.cert = value()?.into(),
            "--journal" => a.journal = value()?.into(),
            "--leases" => a.leases = value()?.into(),
            "--iw" => a.iw = value()?,
            "--parent-hint" => {
                a.hint = weftos_leaf_types::discovery::parse_parent_hint(&value()?).map_err(|e| format!("--parent-hint: {e}"))?
            }
            "--interval" => {
                a.interval = value()?.parse().ok().filter(|s| (30..=86_400).contains(s)).ok_or("--interval must be 30..=86400 seconds")?
            }
            "--once" => a.once = true,
            "--print-telemetry" => a.print = true,
            other => return Err(format!("unknown argument {other:?} (see --help)")),
        }
    }
    Ok(Cli::Run(a))
}

fn log(msg: impl AsRef<str>) {
    eprintln!("[router-leaf] {}", msg.as_ref());
}

const PROBE_WAIT: Duration = Duration::from_secs(3);

fn once(a: &Args) -> ExitCode {
    let id = match Identity::load(&a.key, &a.cert) {
        Ok(id) => {
            log(format!("leaf id {} scope {}", id.leaf_id(), id.cert.parent_scope));
            Some(id)
        }
        Err(e) => {
            log(format!("no usable identity ({e}); probing with a throwaway id, nothing can verify"));
            None
        }
    };
    let plan = weftos_leaf_types::discovery::probe_plan(a.hint);
    match link::discover(id.as_ref(), &plan, PROBE_WAIT) {
        Err(e) => {
            log(format!("discovery failed: {e}"));
            ExitCode::from(1)
        }
        Ok(d) => {
            let probes: Vec<String> = d.probes.iter().map(ToString::to_string).collect();
            log(format!("probes sent: {}", probes.join(", ")));
            if !d.rejected.is_empty() {
                let r: Vec<String> = d.rejected.iter().map(ToString::to_string).collect();
                log(format!("unverified replies from: {}", r.join(", ")));
            }
            if let Some(e) = d.last_error {
                log(format!("last socket error: {e}"));
            }
            match d.endpoint {
                Some(ep) => {
                    println!("parent found: {ep}");
                    ExitCode::SUCCESS
                }
                None => {
                    println!("no parent found");
                    ExitCode::from(2)
                }
            }
        }
    }
}

fn cycle(a: &Args, id: &Identity, journal: &mut Journal) {
    let now = unix_now();
    let leaf_id = id.leaf_id();
    let topic = envelope::input_topic(&leaf_id);
    let seq = journal.queue.next_seq;
    let mut snap = telemetry::snapshot(&a.leases, &a.iw, now);
    match telemetry::fit(&mut snap, 16 * 1024, |v| envelope::publish(&leaf_id, &topic, seq, now, v)) {
        None => log("telemetry snapshot cannot fit the 16 KiB payload bound; skipped"),
        Some(payload) => match journal.enqueue(id, topic, payload) {
            Ok(Enqueued::Stored(seq)) => log(format!("journaled telemetry seq {seq}")),
            Ok(Enqueued::Full) => log("journal full; this snapshot is dropped until the parent acknowledges backlog"),
            Err(e) => log(format!("journal write failed: {e}")),
        },
    }
    if journal.queue.pending.is_empty() {
        return;
    }
    let plan = weftos_leaf_types::discovery::probe_plan(a.hint);
    let endpoint = match link::discover(Some(id), &plan, PROBE_WAIT) {
        Ok(d) => match d.endpoint {
            Some(ep) => ep,
            None => {
                log(format!("no parent found; {} frame(s) held", journal.queue.pending.len()));
                return;
            }
        },
        Err(e) => {
            log(format!("discovery failed: {e}"));
            return;
        }
    };
    match link::replay(journal, endpoint, Duration::from_secs(5)) {
        Ok(n) => log(format!("parent {endpoint} acknowledged {n} frame(s)")),
        Err(e) => log(format!("replay to {endpoint} stopped: {e}; {} frame(s) held", journal.queue.pending.len())),
    }
}

fn run(a: &Args) -> ExitCode {
    let id = match Identity::load(&a.key, &a.cert) {
        Ok(id) => id,
        Err(e) => {
            log(format!("no usable identity: {e}"));
            return ExitCode::from(1);
        }
    };
    if !id.can("input.publish") {
        log("certificate lacks input.publish; telemetry cannot be published");
        return ExitCode::from(1);
    }
    let mut journal = match Journal::open(&a.journal, &id) {
        Ok(j) => j,
        Err(e) => {
            log(format!("journal unavailable: {e}"));
            return ExitCode::from(1);
        }
    };
    log(format!(
        "leaf {} scope {} interval {}s, {} journaled frame(s), next seq {}",
        id.leaf_id(), id.cert.parent_scope, a.interval, journal.queue.pending.len(), journal.queue.next_seq
    ));
    loop {
        cycle(a, &id, &mut journal);
        std::thread::sleep(Duration::from_secs(a.interval));
    }
}

fn main() -> ExitCode {
    let args = match parse(std::env::args().skip(1)) {
        Ok(Cli::Exit(text)) => {
            print!("{text}");
            return ExitCode::SUCCESS;
        }
        Ok(Cli::Run(a)) => a,
        Err(e) => {
            eprintln!("weftos-router-leaf: {e}");
            return ExitCode::from(64);
        }
    };
    if args.print {
        println!("{}", telemetry::snapshot(&args.leases, &args.iw, unix_now()));
        return ExitCode::SUCCESS;
    }
    if args.once { once(&args) } else { run(&args) }
}
