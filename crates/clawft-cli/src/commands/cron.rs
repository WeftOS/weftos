//! `weft cron` -- manage scheduled jobs.
//!
//! Routes cron operations through the kernel daemon via RPC (ADR-021).
//! `list` falls back to reading the local JSONL store (with a warning naming
//! the socket tried) when the daemon is not running; add, remove, enable
//! and run need a running daemon and fail with the socket path otherwise.
//!
//! The storage file is located at `~/.clawft/cron.jsonl` (or
//! `~/.nanobot/cron.jsonl` as fallback).
//!
//! # Examples
//!
//! ```text
//! weft cron list
//! weft cron add --name "daily report" --interval 86400 --command "Generate report"
//! weft cron remove job-abc123
//! weft cron enable job-abc123
//! weft cron disable job-abc123
//! weft cron run job-abc123
//! ```

use std::path::{Path, PathBuf};

use chrono::{TimeZone, Utc};
use comfy_table::{Table, presets::UTF8_FULL};

use clawft_rpc::Request;
use clawft_types::config::Config;
use clawft_types::cron::{CronJob, ScheduleKind};

/// Default cron store filename (JSONL, shared with CronService).
const CRON_STORE_FILENAME: &str = "cron.jsonl";

/// Legacy flat-JSON filename for migration detection.
const LEGACY_STORE_FILENAME: &str = "cron.json";

/// Resolve the cron store file path.
///
/// Tries `~/.clawft/cron.jsonl`, then `~/.nanobot/cron.jsonl`.
/// Returns the first path whose parent directory exists.
fn cron_store_path() -> PathBuf {
    if let Some(home) = dirs::home_dir() {
        let clawft_path = home.join(".clawft").join(CRON_STORE_FILENAME);
        if clawft_path.parent().is_some_and(|p| p.exists()) {
            return clawft_path;
        }
        let nanobot_path = home.join(".nanobot").join(CRON_STORE_FILENAME);
        if nanobot_path.parent().is_some_and(|p| p.exists()) {
            return nanobot_path;
        }
        // Default to .clawft
        return clawft_path;
    }
    PathBuf::from(CRON_STORE_FILENAME)
}

/// Attempt migration from legacy flat-JSON format to JSONL.
///
/// If a `cron.json` file exists alongside the JSONL path and the JSONL
/// file does not exist, imports the jobs from the legacy file.
fn migrate_legacy_store(jsonl_path: &Path) {
    let legacy_path = jsonl_path.with_file_name(LEGACY_STORE_FILENAME);
    if !legacy_path.exists() || jsonl_path.exists() {
        return;
    }

    let content = match std::fs::read_to_string(&legacy_path) {
        Ok(c) => c,
        Err(_) => return,
    };

    // Try parsing as a CronStore (legacy flat JSON format).
    if let Ok(store) = serde_json::from_str::<clawft_types::cron::CronStore>(&content) {
        for job in &store.jobs {
            if let Err(e) =
                clawft_services::cron_service::storage::append_create_sync(jsonl_path, job)
            {
                eprintln!("warning: failed to migrate job '{}': {e}", job.id);
            }
        }
        let count = store.jobs.len();
        if count > 0 {
            eprintln!(
                "Migrated {count} job(s) from legacy {} to {}",
                legacy_path.display(),
                jsonl_path.display()
            );
        }
    }
}

/// Load jobs from the JSONL store.
fn load_jobs(path: &Path) -> anyhow::Result<Vec<CronJob>> {
    clawft_services::cron_service::storage::load_jobs_sync(path)
        .map_err(|e| anyhow::anyhow!("failed to load cron store at {}: {e}", path.display()))
}

/// Format a `DateTime<Utc>` as a human-readable string, or "-" if `None`.
fn format_ts(dt: Option<chrono::DateTime<Utc>>) -> String {
    match dt {
        Some(dt) => dt.format("%Y-%m-%d %H:%M:%S").to_string(),
        None => "-".into(),
    }
}

/// List all cron jobs in a table.
///
/// Tries daemon RPC first; falls back to direct file I/O.
pub async fn cron_list(_config: &Config) -> anyhow::Result<()> {
    if let Ok(mut client) = crate::commands::daemon_conn::connect_opt().await.ok_or(()) {
        let resp = client.simple_call("cron.list").await?;
        if resp.ok {
            let data = resp.result.unwrap_or_default();
            println!("{}", serde_json::to_string_pretty(&data)?);
            return Ok(());
        }
        // If the daemon returned an error (e.g. unknown method), fall through.
        if let Some(ref err) = resp.error
            && !err.contains("unknown method")
        {
            anyhow::bail!("{err}");
        }
        eprintln!(
            "warning: daemon does not support cron.list yet, falling back to local store (deprecated)"
        );
    }

    eprintln!(
        "{}",
        super::daemon_fallback::local_note("listing the local cron store (deprecated)").await
    );
    cron_list_local()
}

/// Direct-file implementation of cron list (will be removed once daemon
/// fully supports cron).
fn cron_list_local() -> anyhow::Result<()> {
    let path = cron_store_path();
    migrate_legacy_store(&path);
    let jobs = load_jobs(&path)?;

    if jobs.is_empty() {
        println!("No cron jobs configured.");
        println!("  Store: {}", path.display());
        return Ok(());
    }

    let mut table = Table::new();
    table.load_preset(UTF8_FULL);
    table.set_header(["ID", "NAME", "SCHEDULE", "ENABLED", "LAST RUN", "NEXT RUN"]);

    for job in &jobs {
        let schedule_str = match job.schedule.kind {
            ScheduleKind::Cron => job.schedule.expr.as_deref().unwrap_or("-").to_owned(),
            ScheduleKind::Every => {
                if let Some(ms) = job.schedule.every_ms {
                    format!("every {ms}ms")
                } else {
                    "every ?".into()
                }
            }
            ScheduleKind::At => match job.schedule.at_ms {
                Some(ms) => Utc
                    .timestamp_millis_opt(ms)
                    .single()
                    .map(|dt| dt.format("%Y-%m-%d %H:%M:%S").to_string())
                    .unwrap_or_else(|| "-".into()),
                None => "-".into(),
            },
            _ => "[unknown schedule]".into(),
        };

        let enabled_str = if job.enabled { "yes" } else { "no" };
        let last_run = format_ts(job.state.last_run_at);
        let next_run = format_ts(job.state.next_run_at);

        table.add_row([
            &job.id,
            &job.name,
            &schedule_str,
            enabled_str,
            &last_run,
            &next_run,
        ]);
    }

    println!("{table}");
    println!("  Store: {}", path.display());
    Ok(())
}

/// Build the `cron.add` params. The keys must match the daemon's
/// `CronAddParams` (`clawft-weave/src/protocol.rs`).
fn cron_add_params(
    name: &str,
    interval_secs: u64,
    command: &str,
    target_pid: Option<u64>,
) -> serde_json::Value {
    serde_json::json!({
        "name": name,
        "interval_secs": interval_secs,
        "command": command,
        "target_pid": target_pid,
    })
}

/// Add a new cron job through the daemon.
pub async fn cron_add(
    name: String,
    interval_secs: u64,
    command: String,
    target_pid: Option<u64>,
    _config: &Config,
) -> anyhow::Result<()> {
    if let Ok(mut client) = crate::commands::daemon_conn::connect_opt().await.ok_or(()) {
        let params = cron_add_params(&name, interval_secs, &command, target_pid);
        let resp = client
            .call(Request::with_params("cron.add", params))
            .await?;
        if resp.ok {
            let data = resp.result.unwrap_or_default();
            let job_id = data
                .get("id")
                .and_then(|v| v.as_str())
                .unwrap_or("(unknown)");
            println!("Cron job '{name}' created with ID: {job_id}");
            return Ok(());
        }
        if let Some(ref err) = resp.error
            && !err.contains("unknown method")
        {
            anyhow::bail!("{err}");
        }
        anyhow::bail!("the running daemon does not support cron.add yet; upgrade it");
    }

    // The daemon owns cron: a job written to a local store it never reads
    // would silently never run.
    Err(super::daemon_fallback::refuse_state_change("adding a cron job").await)
}

/// Remove a cron job by ID.
///
/// Tries daemon RPC first; falls back to direct file I/O.
pub async fn cron_remove(job_id: String, _config: &Config) -> anyhow::Result<()> {
    if let Ok(mut client) = crate::commands::daemon_conn::connect_opt().await.ok_or(()) {
        let params = serde_json::json!({ "id": job_id });
        let resp = client
            .call(Request::with_params("cron.remove", params))
            .await?;
        if resp.ok {
            println!("Cron job '{job_id}' removed.");
            return Ok(());
        }
        if let Some(ref err) = resp.error
            && !err.contains("unknown method")
        {
            anyhow::bail!("{err}");
        }
        anyhow::bail!("the running daemon does not support cron.remove yet; upgrade it");
    }

    // The daemon owns cron: a job written to a local store it never reads
    // would silently never run.
    Err(super::daemon_fallback::refuse_state_change("removing a cron job").await)
}

/// Enable or disable a cron job.
///
/// Tries daemon RPC first; falls back to direct file I/O with a
/// deprecation warning if the daemon does not support the method yet.
pub async fn cron_enable(job_id: String, enabled: bool, _config: &Config) -> anyhow::Result<()> {
    let method = if enabled {
        "cron.enable"
    } else {
        "cron.disable"
    };

    if let Ok(mut client) = crate::commands::daemon_conn::connect_opt().await.ok_or(()) {
        let params = serde_json::json!({ "id": job_id });
        let resp = client.call(Request::with_params(method, params)).await?;
        if resp.ok {
            let state = if enabled { "enabled" } else { "disabled" };
            println!("Cron job '{job_id}' {state}.");
            return Ok(());
        }
        if let Some(ref err) = resp.error
            && !err.contains("unknown method")
        {
            anyhow::bail!("{err}");
        }
        anyhow::bail!("the running daemon does not support {method} yet; upgrade it");
    }

    // The daemon owns cron: a job written to a local store it never reads
    // would silently never run.
    Err(super::daemon_fallback::refuse_state_change("enabling or disabling a cron job").await)
}

/// Manually trigger a cron job (not implemented by the kernel).
pub async fn cron_run(job_id: String, _config: &Config) -> anyhow::Result<()> {
    anyhow::bail!(
        "`weft cron run {job_id}` is not implemented: the kernel cron service only fires \
         jobs on their interval and has no manual-trigger call. Use `weft cron enable` / \
         `weft cron disable` to control a job, or `weft cron list` to see its state."
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use clawft_types::cron::{CronJobState, CronPayload, CronSchedule};

    #[test]
    fn format_ts_none() {
        assert_eq!(format_ts(None), "-");
    }

    #[test]
    fn format_ts_valid() {
        // 2023-11-14 22:13:20 UTC
        let dt = Utc.timestamp_millis_opt(1_700_000_000_000).unwrap();
        let result = format_ts(Some(dt));
        assert!(result.contains("2023"));
        assert!(result.contains("22:13:20"));
    }

    #[test]
    fn format_ts_epoch() {
        let result = format_ts(Some(chrono::DateTime::UNIX_EPOCH));
        assert!(result.contains("1970"));
    }

    #[test]
    fn cron_store_path_returns_something() {
        let path = cron_store_path();
        assert!(path.to_string_lossy().contains("cron.jsonl"));
    }

    #[test]
    fn cron_add_params_match_daemon_shape() {
        assert_eq!(
            cron_add_params("health", 30, "ping", Some(7)),
            serde_json::json!({
                "name": "health",
                "interval_secs": 30,
                "command": "ping",
                "target_pid": 7,
            })
        );
    }

    #[test]
    fn cron_add_params_without_target() {
        assert_eq!(
            cron_add_params("health", 30, "ping", None),
            serde_json::json!({
                "name": "health",
                "interval_secs": 30,
                "command": "ping",
                "target_pid": null,
            })
        );
    }

    #[tokio::test]
    async fn cron_list_with_empty_store() {
        // Smoke test: should not panic. `cron_list` is async, so the future
        // must be awaited — otherwise the body never runs and the test is a
        // no-op.
        let config = Config::default();
        let _ = cron_list(&config).await;
    }

    #[test]
    fn jsonl_roundtrip_via_sync_helpers() {
        let dir =
            std::env::temp_dir().join(format!("clawft-cron-cli-test-{}", uuid::Uuid::new_v4()));
        let path = dir.join("cron.jsonl");

        let now = Utc::now();
        let job = CronJob {
            id: "test-rt-1".into(),
            name: "roundtrip".into(),
            enabled: true,
            schedule: CronSchedule {
                kind: ScheduleKind::Cron,
                at_ms: None,
                every_ms: None,
                expr: Some("0 9 * * *".into()),
                tz: Some("UTC".into()),
            },
            payload: CronPayload::default(),
            state: CronJobState::default(),
            created_at: now,
            updated_at: now,
            delete_after_run: false,
        };

        clawft_services::cron_service::storage::append_create_sync(&path, &job).unwrap();
        let loaded = load_jobs(&path).unwrap();
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].id, "test-rt-1");
        assert_eq!(loaded[0].name, "roundtrip");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn enable_disable_via_jsonl() {
        let dir =
            std::env::temp_dir().join(format!("clawft-cron-cli-test-{}", uuid::Uuid::new_v4()));
        let path = dir.join("cron.jsonl");

        let now = Utc::now();
        let job = CronJob {
            id: "j1".into(),
            name: "test".into(),
            enabled: true,
            schedule: CronSchedule::default(),
            payload: CronPayload::default(),
            state: CronJobState::default(),
            created_at: now,
            updated_at: now,
            delete_after_run: false,
        };

        clawft_services::cron_service::storage::append_create_sync(&path, &job).unwrap();
        clawft_services::cron_service::storage::append_update_sync(
            &path,
            "j1",
            "enabled",
            &serde_json::json!(false),
        )
        .unwrap();

        let loaded = load_jobs(&path).unwrap();
        assert!(!loaded[0].enabled);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn remove_via_jsonl() {
        let dir =
            std::env::temp_dir().join(format!("clawft-cron-cli-test-{}", uuid::Uuid::new_v4()));
        let path = dir.join("cron.jsonl");

        let now = Utc::now();
        let make = |id: &str, name: &str| CronJob {
            id: id.into(),
            name: name.into(),
            enabled: true,
            schedule: CronSchedule::default(),
            payload: CronPayload::default(),
            state: CronJobState::default(),
            created_at: now,
            updated_at: now,
            delete_after_run: false,
        };

        clawft_services::cron_service::storage::append_create_sync(&path, &make("j1", "a"))
            .unwrap();
        clawft_services::cron_service::storage::append_create_sync(&path, &make("j2", "b"))
            .unwrap();
        clawft_services::cron_service::storage::append_delete_sync(&path, "j1").unwrap();

        let loaded = load_jobs(&path).unwrap();
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].id, "j2");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
