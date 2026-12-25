use std::path::PathBuf;
use std::time::Duration;

use clap::{Parser, Subcommand, ValueEnum};
use ed25519_dalek::{SigningKey, VerifyingKey};
use tracing_subscriber::EnvFilter;

use weftos_workflow_rvf::{
    apply_workflow_rv_schema, connect_pg, export_all_unexported_runs, export_run_to_rvf,
    hydrate_rvf_to_pg, query_rvf_container, serve_live_rvf_world, verify_live_rvf_file,
    verify_rvf_container, watch_and_archive_terminal_runs, BridgeError, LiveRvfWorld, Result,
    SearchEngine,
};

#[derive(Copy, Clone, Debug, ValueEnum)]
enum CliSearchEngine {
    Hnsw,
    Rabitq,
    Diskann,
}

impl From<CliSearchEngine> for SearchEngine {
    fn from(v: CliSearchEngine) -> Self {
        match v {
            CliSearchEngine::Hnsw => SearchEngine::Hnsw,
            CliSearchEngine::Rabitq => SearchEngine::RabitQ,
            CliSearchEngine::Diskann => SearchEngine::DiskAnn,
        }
    }
}

#[derive(Parser, Debug)]
#[command(
    name = "weftos-workflow-rvf",
    version,
    about = "Live RVF Cognitive Container World + RuVector-Postgres bridge for Vercel Durable Workflows"
)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand, Debug)]
enum Commands {
    /// Serve a live `.rvf` file as a Vercel Durable Workflow v5 World (zero Postgres, zero SQLite).
    Serve {
        /// Path to the live `.rvf` container file (created if missing).
        #[arg(long, env = "WORKFLOW_RVF_PATH")]
        rvf: PathBuf,
        /// Loopback address to bind (use `127.0.0.1:0` for ephemeral port).
        /// Other addresses are refused.
        #[arg(long, default_value = "127.0.0.1:0")]
        listen: String,
        /// Optional 64-char hex Ed25519 signing seed to attest live witness updates.
        /// Prefer the environment variable: command lines are visible to other users.
        #[arg(long, env = "WORKFLOW_RVF_SIGNING_KEY_HEX", hide_env_values = true)]
        sign_key_hex: Option<String>,
    },
    /// Create a Copy-on-Write (COW) child `.rvf` branch from an existing live `.rvf` World.
    LiveBranch {
        /// Parent live `.rvf` path.
        #[arg(long)]
        parent: PathBuf,
        /// Child `.rvf` path to create via `RvfStore::branch()`: a new file in
        /// the parent's directory.
        #[arg(long)]
        child: PathBuf,
        /// Signing seed, required when the parent is signed.
        #[arg(long, env = "WORKFLOW_RVF_SIGNING_KEY_HEX", hide_env_values = true)]
        sign_key_hex: Option<String>,
    },
    /// Semantically query a live `.rvf` World using HNSW, 1-bit RaBitQ, or DiskANN Vamana.
    LiveQuery {
        /// Live `.rvf` container path.
        rvf_path: PathBuf,
        #[arg(long)]
        text: String,
        #[arg(long, value_enum, default_value_t = CliSearchEngine::Hnsw)]
        engine: CliSearchEngine,
        #[arg(long, default_value_t = 5)]
        top_k: usize,
        #[arg(long)]
        record_kind: Option<String>,
        #[arg(long)]
        status: Option<String>,
    },
    /// Verify the live SHAKE-256 witness chain and COW lineage of a live `.rvf` World.
    LiveVerify {
        rvf_path: PathBuf,
        /// Optional 64-char hex Ed25519 public key to require and verify against.
        #[arg(long)]
        expected_pubkey_hex: Option<String>,
    },
    /// Print storage, vector, witness, and COW lineage statistics for a live `.rvf` World.
    LiveStats { rvf_path: PathBuf },
    /// Apply the idempotent `workflow_rv` RuVector schema and terminal-run trigger (Postgres bridge).
    Migrate {
        #[arg(long, env = "WORKFLOW_POSTGRES_URL", hide_env_values = true)]
        database_url: String,
    },
    /// Export a single workflow run from ruvector-postgres into a sealed `.rvf` container.
    Export {
        #[arg(long, env = "WORKFLOW_POSTGRES_URL", hide_env_values = true)]
        database_url: String,
        #[arg(long)]
        run_id: String,
        #[arg(long)]
        out: PathBuf,
        /// Optional 64-char hex Ed25519 signing seed to attest the container.
        #[arg(long, env = "WORKFLOW_RVF_SIGNING_KEY_HEX", hide_env_values = true)]
        sign_key_hex: Option<String>,
    },
    /// Export all unexported terminal workflow runs into `<out_dir>/<run_id>.rvf`.
    ExportAll {
        #[arg(long, env = "WORKFLOW_POSTGRES_URL", hide_env_values = true)]
        database_url: String,
        #[arg(long)]
        out_dir: PathBuf,
        #[arg(long, env = "WORKFLOW_RVF_SIGNING_KEY_HEX", hide_env_values = true)]
        sign_key_hex: Option<String>,
    },
    /// Watch PostgreSQL `LISTEN workflow_rv_terminal_run` and auto-seal completed runs into `.rvf`.
    Watch {
        #[arg(long, env = "WORKFLOW_POSTGRES_URL", hide_env_values = true)]
        database_url: String,
        #[arg(long)]
        out_dir: PathBuf,
        #[arg(long, default_value_t = 30)]
        sweep_seconds: u64,
        #[arg(long, env = "WORKFLOW_RVF_SIGNING_KEY_HEX", hide_env_values = true)]
        sign_key_hex: Option<String>,
    },
    /// Verify a sealed `.rvf` archive container offline (SHAKE-256 witness chain, vector integrity, optional Ed25519 signature).
    Verify {
        rvf_path: PathBuf,
        /// Optional 64-char hex Ed25519 public key to require and verify against.
        #[arg(long)]
        expected_pubkey_hex: Option<String>,
    },
    /// Semantically query a sealed `.rvf` archive container offline (no Postgres required).
    Query {
        rvf_path: PathBuf,
        #[arg(long)]
        text: String,
        #[arg(long, default_value_t = 5)]
        top_k: usize,
    },
    /// Verify a sealed `.rvf` archive container and hydrate its embeddings, causal edges, and snapshot into ruvector-postgres.
    Hydrate {
        rvf_path: PathBuf,
        #[arg(long, env = "WORKFLOW_POSTGRES_URL", hide_env_values = true)]
        database_url: String,
        #[arg(long)]
        expected_pubkey_hex: Option<String>,
    },
}

fn parse_hex_32(label: &str, hex_str: &str) -> Result<[u8; 32]> {
    let bytes = hex::decode(hex_str.trim())
        .map_err(|e| BridgeError::InvalidArgument(format!("invalid {label} hex: {e}")))?;
    bytes.try_into().map_err(|_| {
        BridgeError::InvalidArgument(format!("{label} must be exactly 32 bytes (64 hex chars)"))
    })
}

fn parse_signing_key(opt: Option<String>) -> Result<Option<SigningKey>> {
    match opt {
        Some(h) => Ok(Some(SigningKey::from_bytes(&parse_hex_32("sign-key", &h)?))),
        None => Ok(None),
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("warn")),
        )
        .init();

    let cli = Cli::parse();

    match cli.command {
        Commands::Serve {
            rvf,
            listen,
            sign_key_hex,
        } => {
            let sk = parse_signing_key(sign_key_hex)?;
            serve_live_rvf_world(rvf, &listen, sk).await?;
        }
        Commands::LiveBranch {
            parent,
            child,
            sign_key_hex,
        } => {
            let mut world = LiveRvfWorld::open(&parent, parse_signing_key(sign_key_hex)?)?;
            let report = world
                .branch_cow(&child)
                .map_err(|e| BridgeError::LiveWorld(e.to_string()))?;
            println!("{}", serde_json::to_string_pretty(&report)?);
        }
        Commands::LiveQuery {
            rvf_path,
            text,
            engine,
            top_k,
            record_kind,
            status,
        } => {
            let mut world = LiveRvfWorld::open(&rvf_path, None)?;
            let hits = world
                .search(
                    &text,
                    engine.into(),
                    top_k,
                    record_kind.as_deref(),
                    status.as_deref(),
                )
                .map_err(|e| BridgeError::LiveWorld(e.to_string()))?;
            println!("{}", serde_json::to_string_pretty(&hits)?);
        }
        Commands::LiveVerify {
            rvf_path,
            expected_pubkey_hex,
        } => {
            let expected = match expected_pubkey_hex {
                Some(h) => Some(
                    VerifyingKey::from_bytes(&parse_hex_32("expected-pubkey", &h)?).map_err(
                        |e| BridgeError::InvalidArgument(format!("invalid expected-pubkey: {e}")),
                    )?,
                ),
                None => None,
            };
            let report = verify_live_rvf_file(&rvf_path, expected.as_ref())?;
            println!("{}", serde_json::to_string_pretty(&report)?);
        }
        Commands::LiveStats { rvf_path } => {
            let world = LiveRvfWorld::open(&rvf_path, None)?;
            println!("{}", serde_json::to_string_pretty(&world.stats())?);
        }
        Commands::Migrate { database_url } => {
            let client = connect_pg(&database_url).await?;
            apply_workflow_rv_schema(&client).await?;
            println!("Applied workflow_rv schema successfully.");
        }
        Commands::Export {
            database_url,
            run_id,
            out,
            sign_key_hex,
        } => {
            let mut client = connect_pg(&database_url).await?;
            let sk = parse_signing_key(sign_key_hex)?;
            let r = export_run_to_rvf(&mut client, &run_id, &out, sk.as_ref()).await?;
            println!(
                "{}",
                serde_json::to_string_pretty(&serde_json::json!({
                    "rvf_path": r.rvf_path,
                    "run_id": r.run_id,
                    "workflow_name": r.workflow_name,
                    "status": r.status,
                    "file_id": hex::encode(r.file_id),
                    "witness_root": hex::encode(r.witness_root),
                    "witness_entries": r.witness_entries,
                    "signed": r.signature.is_some(),
                    "signer_pubkey": r.signer_pubkey.as_deref().map(hex::encode),
                    "encryption_mode": r.encryption_mode,
                    "event_count": r.event_count,
                    "step_count": r.step_count,
                    "vector_count": r.vector_count,
                }))?
            );
        }
        Commands::ExportAll {
            database_url,
            out_dir,
            sign_key_hex,
        } => {
            let mut client = connect_pg(&database_url).await?;
            let sk = parse_signing_key(sign_key_hex)?;
            let receipts = export_all_unexported_runs(&mut client, &out_dir, sk.as_ref()).await?;
            println!("{}", serde_json::to_string_pretty(&receipts)?);
        }
        Commands::Watch {
            database_url,
            out_dir,
            sweep_seconds,
            sign_key_hex,
        } => {
            let sk = parse_signing_key(sign_key_hex)?;
            watch_and_archive_terminal_runs(
                &database_url,
                out_dir,
                sk,
                Duration::from_secs(sweep_seconds.max(1)),
            )
            .await?;
        }
        Commands::Verify {
            rvf_path,
            expected_pubkey_hex,
        } => {
            let expected_pk = match expected_pubkey_hex {
                Some(h) => Some(parse_hex_32("expected-pubkey", &h)?),
                None => None,
            };
            let verified = verify_rvf_container(&rvf_path, expected_pk.as_ref())?;
            println!(
                "{}",
                serde_json::to_string_pretty(&serde_json::json!({
                    "verified": true,
                    "run_id": verified.run_id,
                    "workflow_name": verified.workflow_name,
                    "status": verified.status,
                    "file_id": verified.file_id_hex,
                    "witness_root": verified.witness_root_hex,
                    "signed": verified.signed,
                    "signer_pubkey": verified.signer_pubkey_hex,
                    "encryption_mode": verified.encryption_mode,
                    "event_count": verified.event_count,
                    "step_count": verified.step_count,
                    "vector_count": verified.vector_count,
                }))?
            );
        }
        Commands::Query {
            rvf_path,
            text,
            top_k,
        } => {
            let hits = query_rvf_container(&rvf_path, &text, top_k, None)?;
            println!("{}", serde_json::to_string_pretty(&hits)?);
        }
        Commands::Hydrate {
            rvf_path,
            database_url,
            expected_pubkey_hex,
        } => {
            let expected_pk = match expected_pubkey_hex {
                Some(h) => Some(parse_hex_32("expected-pubkey", &h)?),
                None => None,
            };
            let mut client = connect_pg(&database_url).await?;
            let report = hydrate_rvf_to_pg(&mut client, &rvf_path, expected_pk.as_ref()).await?;
            println!(
                "{}",
                serde_json::to_string_pretty(&serde_json::json!({
                    "hydrated": true,
                    "run_id": report.run_id,
                    "witness_root": report.witness_root_hex,
                    "hydrated_vectors": report.hydrated_vectors,
                    "hydrated_edges": report.hydrated_edges,
                }))?
            );
        }
    }

    Ok(())
}
