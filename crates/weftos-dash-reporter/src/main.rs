//! `weft-dash-reporter`: raw Prometheus readings (`vsrgrp.metrics.v1`) on the node
//! heartbeat, `POST /api/nodes/heartbeat` with `report.metrics`.

use std::process::ExitCode;
use std::time::{Duration, SystemTime};

use clawft_types::cog_topics::MetricsV1;
use weftos_dash_reporter::cards::{self, Ours};
use weftos_dash_reporter::config::{self, Config};
use weftos_dash_reporter::heartbeat::{Beat, NodeConfig, Reporter};
use weftos_dash_reporter::http::client::{ControlPlane, RotateError};
use weftos_dash_reporter::http::token::{self, Token};
use weftos_dash_reporter::payload::{self, TickInput};
use weftos_dash_reporter::prom;
use weftos_dash_reporter::selfstat::SelfStat;

/// Config or usage error, including a missing or unusable token (fail closed).
const EXIT_CONFIG: u8 = 2;
/// Rotation refused with 413 (request body over 1024 bytes).
const EXIT_ROTATE_TOO_LARGE: u8 = 4;
/// Rotation refused with 400 (malformed request).
const EXIT_ROTATE_MALFORMED: u8 = 5;
/// Ticks between footprint log lines (an hour at 15 s).
const FOOTPRINT_EVERY: u64 = 240;

fn log(msg: &str) {
    eprintln!("weft-dash-reporter: {msg}");
}

fn usage() -> String {
    let mut s = String::from(
        "usage: weft-dash-reporter [run|once|dry-run|rotate] [--key value ...]\n\n\
         run      heartbeat every cadence with report.metrics (default); needs --token-file and --node-id\n\
         once     one heartbeat, then exit\n\
         dry-run  print one tick's report (metrics + views) to stdout; sends nothing, needs no token\n\
         rotate   rotate the node token and write the new one to the token file\n",
    );
    #[cfg(feature = "cogbus")]
    s.push_str(
        "cogbus   optional: publish on the node's cogbus as a reading (not the vsgrp-cp attach)\n",
    );
    s.push_str("\nkeys (flag or WEFT_DASH_<KEY>):\n");
    for (k, d, what) in config::KEYS {
        s.push_str(&format!("  --{k:<18} {what} [{d}]\n"));
    }
    s
}

fn fail(msg: &str) -> ExitCode {
    log(msg);
    ExitCode::from(EXIT_CONFIG)
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (flags, words) = match config::parse_args(&args) {
        Ok(p) => p,
        Err(e) => return fail(&format!("{e:#}")),
    };
    let cmd = words.first().cloned().unwrap_or_else(|| "run".into());
    if matches!(cmd.as_str(), "help" | "-h" | "--help") {
        print!("{}", usage());
        return ExitCode::SUCCESS;
    }
    let cfg = match Config::resolve(&flags, &|k| std::env::var(k).ok()) {
        Ok(c) => c,
        Err(e) => return fail(&format!("{e:#}")),
    };
    match cmd.as_str() {
        "rotate" => rotate(&cfg),
        "run" | "once" | "dry-run" => heartbeat(&cmd, &cfg),
        #[cfg(feature = "cogbus")]
        "cogbus" => cogbus::run(&cfg),
        other => fail(&format!("unknown command {other:?}\n{}", usage())),
    }
}

fn ours(cfg: &Config) -> Result<Ours, String> {
    let (ours, warn) = cards::resolve_persisted(&cfg.ours, &cfg.sysfs_accel, &cfg.ours_file())?;
    if let Some(w) = warn {
        log(&w);
    }
    if ours.is_unclaimed() {
        log(
            "no-claim mode: no cards are ours; ours series not queried, ours.json not written, every card reported as other",
        );
        return Ok(ours);
    }
    log(&format!(
        "ours ({}) = {}",
        ours.resolved_as,
        ours.bus_ids.join(", ")
    ));
    Ok(ours)
}

/// One tick: the registry against Prometheus, notes logged.
fn tick(rt: &tokio::runtime::Runtime, src: &prom::Http, cfg: &Config, ours: &Ours) -> MetricsV1 {
    let input = TickInput {
        registry: &cfg.registry,
        ours,
        cadence: cfg.cadence,
        prometheus: src.base(),
        now: SystemTime::now(),
    };
    let (m, notes) = rt.block_on(payload::collect_with_notes(src, &input));
    for n in notes {
        log(&n);
    }
    m
}

fn heartbeat(cmd: &str, cfg: &Config) -> ExitCode {
    // Fail closed before any query: no token file, no node id, no start.
    let node = if cmd == "dry-run" {
        NodeConfig {
            cp_url: cfg.cp_url.clone(),
            token_file: cfg.token_file.clone(),
            node_id: cfg.node_id.clone(),
            installation_id: cfg.installation_id.clone(),
            kind: cfg.kind.clone(),
            budget_bytes: cfg.budget_bytes,
            views: cfg.views,
            timeout: cfg.http_timeout,
        }
    } else {
        let node = match cfg.node() {
            Ok(n) => n,
            Err(e) => return fail(&format!("{e:#}")),
        };
        if let Err(e) = Token::read(&node.token_file) {
            return fail(&format!(
                "not starting: {e} ({})",
                node.token_file.display()
            ));
        }
        if token::too_open(&node.token_file) {
            log(&format!(
                "warning: {} is readable by group/others; chmod 600 it",
                node.token_file.display()
            ));
        }
        node
    };
    let ours = match ours(cfg) {
        Ok(o) => o,
        Err(e) => return fail(&e),
    };
    let rt = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => return fail(&format!("runtime: {e}")),
    };
    let src = match prom::Http::new(&cfg.prom_url, cfg.prom_timeout) {
        Ok(p) => p,
        Err(e) => return fail(&e),
    };
    let mut rep = match Reporter::new(node) {
        Ok(r) => r,
        Err(e) => return fail(&e),
    };
    if cmd == "dry-run" {
        return match rep.report(tick(&rt, &src, cfg, &ours)) {
            Ok(r) => {
                println!("{}", serde_json::to_string_pretty(&r).unwrap_or_default());
                ExitCode::SUCCESS
            }
            Err(n) => {
                log(&format!("report is {n} bytes even after trimming"));
                ExitCode::FAILURE
            }
        };
    }
    log(&format!(
        "heartbeat to {}/api/nodes/heartbeat every {}s",
        cfg.cp_url.trim_end_matches('/'),
        cfg.cadence.as_secs()
    ));
    let mut last = String::new();
    let mut n: u64 = 0;
    loop {
        // The blocking heartbeat runs outside the runtime; only Prometheus reads use it.
        let beat = rep.beat(tick(&rt, &src, cfg, &ours));
        let text = match &beat {
            Beat::Ok(p) => format!(
                "ok; actions acked {}, already-accepted {}, unacked {}",
                p.acked, p.already_accepted, p.unacked
            ),
            Beat::Rejected(s) => {
                format!("rejected ({s}): the dashboard does not accept the token; still running")
            }
            Beat::TooLarge(len) => format!("report refused as too large (413, {len} bytes)"),
            Beat::BadRequest => "heartbeat refused as invalid (400)".to_owned(),
            Beat::Failed(e) => format!("failed: {e}"),
        };
        let delay = rep.next_delay(cfg.cadence);
        if text != last || !matches!(beat, Beat::Ok(_)) {
            log(&format!("heartbeat {text}; next in {}s", delay.as_secs()));
            last = text;
        }
        if n.is_multiple_of(FOOTPRINT_EVERY) {
            let s = SelfStat::read();
            log(&format!(
                "footprint rss_kib={:?} cpus={:?} mems={:?}",
                s.rss_kib, s.cpus_allowed, s.mems_allowed
            ));
        }
        n += 1;
        if cmd == "once" {
            return if matches!(beat, Beat::Ok(_)) {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            };
        }
        std::thread::sleep(delay);
    }
}

fn rotate(cfg: &Config) -> ExitCode {
    let node = match cfg.node() {
        Ok(n) => n,
        Err(e) => return fail(&format!("{e:#}")),
    };
    let token = match Token::read(&node.token_file) {
        Ok(t) => t,
        Err(e) => return fail(&e.to_string()),
    };
    let cp = match ControlPlane::new(&node.cp_url, Duration::from_secs(20)) {
        Ok(c) => c,
        Err(e) => return fail(&e),
    };
    match cp.rotate(&token, &node.node_id) {
        Ok(new) => match new.write(&node.token_file) {
            Ok(()) => {
                log("token rotated; new token written to the token file");
                ExitCode::SUCCESS
            }
            Err(e) => {
                // The old token is already revoked; the new one could not be stored.
                log(&format!(
                    "token rotated but writing {} failed: {e}; issue a new token",
                    node.token_file.display()
                ));
                ExitCode::FAILURE
            }
        },
        Err(e @ RotateError::BodyTooLarge(_)) => {
            log(&e.to_string());
            ExitCode::from(EXIT_ROTATE_TOO_LARGE)
        }
        Err(e @ RotateError::Malformed) => {
            log(&e.to_string());
            ExitCode::from(EXIT_ROTATE_MALFORMED)
        }
        Err(e) => {
            log(&e.to_string());
            ExitCode::FAILURE
        }
    }
}

/// The optional cogbus reading path (feature `cogbus`); not the vsgrp-cp attach.
#[cfg(feature = "cogbus")]
mod cogbus {
    use super::*;
    use weftos_dash_reporter::publish;

    const MAX_RECONNECT: Duration = Duration::from_secs(300);

    pub fn run(cfg: &Config) -> ExitCode {
        let ours = match ours(cfg) {
            Ok(o) => o,
            Err(e) => return fail(&e),
        };
        let rt = match tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
        {
            Ok(rt) => rt,
            Err(e) => return fail(&format!("runtime: {e}")),
        };
        let src = match prom::Http::new(&cfg.prom_url, cfg.prom_timeout) {
            Ok(p) => p,
            Err(e) => return fail(&e),
        };
        let topic = publish::local_topic(&cfg.topic_kind, &cfg.source_id);
        let mut backoff = Duration::from_secs(1);
        loop {
            let res: Result<(), String> = rt.block_on(async {
                let bus = weftos_cogbus::Client::from_env()
                    .await
                    .map_err(|e| e.to_string())?;
                log(&format!(
                    "connected to cogbus as {}; publishing {topic}",
                    bus.instance_id()
                ));
                loop {
                    let now = SystemTime::now();
                    let input = TickInput {
                        registry: &cfg.registry,
                        ours: &ours,
                        cadence: cfg.cadence,
                        prometheus: src.base(),
                        now,
                    };
                    let m = payload::collect(&src, &input).await;
                    let parts: Vec<MetricsV1> = payload::split(m, cfg.budget_bytes)
                        .into_iter()
                        .filter(|p| p.validate().is_ok())
                        .collect();
                    publish::tick(
                        &bus,
                        &cfg.topic_kind,
                        &cfg.source_id,
                        payload::t_ns(now),
                        parts,
                    )
                    .await?;
                    tokio::time::sleep(cfg.cadence).await;
                }
            });
            if let Err(e) = res {
                log(&format!(
                    "cogbus {topic}: {e}; retrying in {}s",
                    backoff.as_secs()
                ));
            }
            std::thread::sleep(backoff);
            backoff = (backoff * 2).min(MAX_RECONNECT);
        }
    }
}
