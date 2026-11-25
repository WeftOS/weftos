//! `weft-dash-reporter`: publish raw Prometheus readings (`vsrgrp.metrics.v1`) on the
//! node's cogbus as `host.metrics/<source_id>`, for the mesh.

use std::process::ExitCode;
use std::time::{Duration, SystemTime};

use weftos_dash_reporter::cards::{self, Ours};
use weftos_dash_reporter::config::{self, Config};
use weftos_dash_reporter::payload::{self, TickInput};
use weftos_dash_reporter::prom;
use weftos_dash_reporter::publish;
use weftos_dash_reporter::selfstat::SelfStat;

/// Config or usage error.
const EXIT_CONFIG: u8 = 2;
/// Longest wait between reconnect attempts to the broker.
const MAX_RECONNECT: Duration = Duration::from_secs(300);
/// Ticks between footprint log lines (an hour at 15 s).
const FOOTPRINT_EVERY: u64 = 240;

fn log(msg: &str) {
    eprintln!("weft-dash-reporter: {msg}");
}

fn usage() -> String {
    let mut s = String::from(
        "usage: weft-dash-reporter [run|once|dry-run] [--key value ...]\n\n\
         run      publish a tick every cadence on the node's cogbus (default; needs WEFTOS_COGBUS\n\
         \x20        and WEFTOS_COGBUS_TOKEN, which the node daemon injects when it places this cog)\n\
         once     publish one tick, then exit\n\
         dry-run  print one tick's message(s) to stdout; publishes nothing\n\nkeys (flag or WEFT_DASH_<KEY>):\n",
    );
    for (k, d, what) in config::KEYS {
        s.push_str(&format!("  --{k:<18} {what} [{d}]\n"));
    }
    s
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (flags, words) = match config::parse_args(&args) {
        Ok(p) => p,
        Err(e) => {
            log(&format!("{e:#}"));
            return ExitCode::from(EXIT_CONFIG);
        }
    };
    let cmd = words.first().cloned().unwrap_or_else(|| "run".into());
    if matches!(cmd.as_str(), "help" | "-h" | "--help") {
        print!("{}", usage());
        return ExitCode::SUCCESS;
    }
    if !matches!(cmd.as_str(), "run" | "once" | "dry-run") {
        log(&format!("unknown command {cmd:?}\n{}", usage()));
        return ExitCode::from(EXIT_CONFIG);
    }
    let cfg = match Config::resolve(&flags, &|k| std::env::var(k).ok()) {
        Ok(c) => c,
        Err(e) => {
            log(&format!("{e:#}"));
            return ExitCode::from(EXIT_CONFIG);
        }
    };
    let (ours, warn) = match cards::resolve_persisted(&cfg.ours, &cfg.sysfs_accel, &cfg.ours_file())
    {
        Ok(o) => o,
        Err(e) => {
            log(&e);
            return ExitCode::from(EXIT_CONFIG);
        }
    };
    if let Some(w) = warn {
        log(&w);
    }
    log(&format!(
        "ours ({}) = {}",
        ours.resolved_as,
        ours.bus_ids.join(", ")
    ));
    // One small current-thread runtime: one task, a few sockets.
    let rt = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            log(&format!("runtime: {e}"));
            return ExitCode::FAILURE;
        }
    };
    rt.block_on(run(&cmd, &cfg, &ours))
}

async fn run(cmd: &str, cfg: &Config, ours: &Ours) -> ExitCode {
    let src = match prom::Http::new(&cfg.prom_url, cfg.prom_timeout) {
        Ok(p) => p,
        Err(e) => {
            log(&e);
            return ExitCode::FAILURE;
        }
    };
    if cmd == "dry-run" {
        for p in tick(&src, cfg, ours, SystemTime::now()).await.1 {
            println!("{}", serde_json::to_string_pretty(&p).unwrap_or_default());
        }
        return ExitCode::SUCCESS;
    }
    let topic = publish::local_topic(&cfg.topic_kind, &cfg.source_id);
    let mut backoff = Duration::from_secs(1);
    let mut n: u64 = 0;
    let mut last_errors = usize::MAX;
    loop {
        let bus = match weftos_cogbus::Client::from_env().await {
            Ok(b) => {
                log(&format!(
                    "connected to cogbus as {}; publishing {topic}",
                    b.instance_id()
                ));
                b
            }
            Err(e) => {
                log(&format!("cogbus: {e}"));
                if cmd == "once" {
                    return ExitCode::FAILURE;
                }
                tokio::time::sleep(backoff).await;
                backoff = (backoff * 2).min(MAX_RECONNECT);
                continue;
            }
        };
        let mut every = tokio::time::interval(cfg.cadence);
        every.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            every.tick().await;
            let now = SystemTime::now();
            let (errors, parts) = tick(&src, cfg, ours, now).await;
            let count = parts.len();
            match publish::tick(
                &bus,
                &cfg.topic_kind,
                &cfg.source_id,
                payload::t_ns(now),
                parts,
            )
            .await
            {
                Ok(seqs) => {
                    // Only a publish that went through proves the link; reset here, not on connect.
                    backoff = Duration::from_secs(1);
                    if n == 0 || errors != last_errors {
                        last_errors = errors;
                        log(&format!(
                            "published {topic} seq {seqs:?} ({count} part(s), {errors} query error(s))"
                        ));
                    }
                }
                Err(e) => {
                    log(&format!("publish {topic}: {e}; reconnecting"));
                    break;
                }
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
                return ExitCode::SUCCESS;
            }
        }
        if cmd == "once" {
            return ExitCode::FAILURE;
        }
        // A refused or failed publish backs off like a failed connect, so a broker that
        // keeps refusing never turns into a once-a-second Prometheus sweep.
        tokio::time::sleep(backoff).await;
        backoff = (backoff * 2).min(MAX_RECONNECT);
    }
}

async fn tick(
    src: &prom::Http,
    cfg: &Config,
    ours: &Ours,
    now: SystemTime,
) -> (usize, Vec<clawft_types::cog_topics::MetricsV1>) {
    let input = TickInput {
        registry: &cfg.registry,
        ours,
        cadence: cfg.cadence,
        prometheus: src.base(),
        now,
    };
    let m = payload::collect(src, &input).await;
    let errors = m.errors.len();
    let parts = payload::split(m, cfg.budget_bytes)
        .into_iter()
        .filter(|p| match p.validate() {
            Ok(()) => true,
            Err(e) => {
                log(&format!(
                    "dropping a part that fails vsrgrp.metrics.v1 validation: {e}"
                ));
                false
            }
        })
        .collect();
    (errors, parts)
}
