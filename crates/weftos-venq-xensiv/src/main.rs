use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use clap::Parser;
use tokio::time::{Instant, sleep};
use tracing_subscriber::EnvFilter;

use weftos_venq_xensiv::cli::Args;
use weftos_venq_xensiv::mesh::{self, KernelEndpoint};
use weftos_venq_xensiv::mqtt::{self, MqttConfig};
use weftos_venq_xensiv::out::{Outputs, now_secs};
use weftos_venq_xensiv::router::{self, RouterError, SessionEnd};
use weftos_venq_xensiv::stats::Stats;
use weftos_venq_xensiv::topics;

const BACKOFF_MIN: Duration = Duration::from_secs(1);
const BACKOFF_MAX: Duration = Duration::from_secs(30);

#[tokio::main]
async fn main() -> ExitCode {
    // stdout is reserved for --dry-run JSON lines.
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")))
        .init();
    let args = Args::parse();
    if let Err(e) = args.validate() {
        eprintln!("error: {e}");
        return ExitCode::from(64);
    }
    run(args).await
}

async fn run(args: Args) -> ExitCode {
    let stats = Arc::new(Stats::default());
    let endpoint = KernelEndpoint { socket: args.kernel_socket.clone(), project: args.project.clone() };
    let live = !args.dry_run;

    let mqtt = (live && !args.no_mqtt).then(|| {
        mqtt::spawn(
            MqttConfig {
                addr: args.mqtt.clone(),
                client_id: format!("weftos-venq-xensiv-{}", args.node),
                status_topic: topics::status_topic(&args.node),
            },
            Arc::clone(&stats),
        )
    });
    let mesh_pub = (live && !args.no_mesh)
        .then(|| mesh::spawn_publisher(endpoint.clone(), Arc::clone(&stats)));

    let outputs = Arc::new(Outputs {
        node: args.node.clone(),
        mesh_topic: args.mesh_topic.clone(),
        dry_run: args.dry_run,
        mesh_enabled: !args.no_mesh,
        mqtt_enabled: !args.no_mqtt,
        mesh: mesh_pub.as_ref().map(|(h, _)| h.clone()),
        mqtt: mqtt.as_ref().map(|(h, _)| h.clone()),
        stats: Arc::clone(&stats),
    });

    let mut background = Vec::new();
    for id in args.leaves() {
        let (ep, out, st) = (endpoint.clone(), Arc::clone(&outputs), Arc::clone(&stats));
        background.push(tokio::spawn(async move {
            mesh::follow_leaf(ep, id, st, mesh::Timing::default(), move |leaf, payload| out.leaf(leaf, payload)).await;
        }));
    }
    if args.stats_interval > 0 {
        let (s, every) = (Arc::clone(&stats), Duration::from_secs(args.stats_interval));
        background.push(tokio::spawn(async move {
            loop {
                sleep(every).await;
                tracing::info!("stats {}", s.line());
            }
        }));
    }

    let code = router_loop(&args, &outputs, &stats).await;

    // Stop producers, then flush the queues in order.
    for t in &background {
        t.abort();
    }
    for t in background {
        let _ = t.await;
    }
    drop(outputs);
    if let Some((handle, join)) = mqtt {
        handle.shutdown().await;
        let _ = tokio::time::timeout(Duration::from_secs(15), join).await;
    }
    if let Some((handle, join)) = mesh_pub {
        drop(handle);
        let _ = tokio::time::timeout(Duration::from_secs(15), join).await;
    }
    tracing::info!("final stats {}", stats.line());
    code
}

/// Resolves on SIGINT or SIGTERM so the orderly shutdown (offline status,
/// DISCONNECT, final stats) runs under systemd and docker as well as Ctrl-C.
struct Shutdown {
    term: tokio::signal::unix::Signal,
}

impl Shutdown {
    fn new() -> std::io::Result<Self> {
        Ok(Self { term: tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())? })
    }

    async fn wait(&mut self) {
        tokio::select! {
            _ = tokio::signal::ctrl_c() => tracing::info!("SIGINT; shutting down"),
            _ = self.term.recv() => tracing::info!("SIGTERM; shutting down"),
        }
    }
}

async fn router_loop(args: &Args, outputs: &Arc<Outputs>, stats: &Stats) -> ExitCode {
    let mut shutdown = match Shutdown::new() {
        Ok(s) => s,
        Err(e) => {
            eprintln!("error: cannot install the SIGTERM handler: {e}");
            return ExitCode::FAILURE;
        }
    };
    let mut backoff = BACKOFF_MIN;
    loop {
        let started = Instant::now();
        let mut on_event = |ev| outputs.handle(ev, now_secs()) && args.once;
        let result = tokio::select! {
            r = router::run_session(&args.router_socket, &mut on_event) => r,
            () = shutdown.wait() => return ExitCode::SUCCESS,
        };
        match result {
            Ok(SessionEnd::Stopped) => return ExitCode::SUCCESS,
            Ok(SessionEnd::Eof) => tracing::warn!("arduino-router closed the socket"),
            Err(RouterError::Conflict { method, detail }) => {
                eprintln!(
                    "error: arduino-router refused to register `{method}`: {detail}\n\
                     another client already provides `{method}`. On the board the Arduino App Lab \
                     app `xensiv-telemetry` (its Python side) provides it: stop that container \
                     first, then start this process."
                );
                return ExitCode::from(2);
            }
            Err(RouterError::Transient(e)) => {
                tracing::warn!(socket = %args.router_socket.display(), "router session: {e:#}");
            }
        }
        Stats::inc(&stats.router_reconnects);
        if started.elapsed() > BACKOFF_MAX {
            backoff = BACKOFF_MIN;
        }
        tokio::select! {
            () = sleep(backoff) => {}
            () = shutdown.wait() => return ExitCode::SUCCESS,
        }
        backoff = (backoff * 2).min(BACKOFF_MAX);
    }
}
