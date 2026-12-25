//! State transitions, applied to a private copy of the world.
//!
//! Nothing here touches the store. [`LiveRvfWorld`](crate::LiveRvfWorld) commits
//! the [`Draft`] and only then adopts it, so a rejected or failed write leaves
//! both memory and disk as they were.

use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use chrono::{DateTime, Utc};
use rvf_crypto::{chain_entry_hash, encode_chain_entry};
use rvf_runtime::{MetadataEntry, MetadataValue, VectorMetadata};
use serde_json::{json, Value};

use crate::embedder::{LocalHashEmbedder, TextEmbedder};
use crate::live_finished::{is_terminal_run_status, refuse_after_finish, Target};
use crate::live_types::*;
use crate::live_verify::{
    stream_close_payload, stream_write_payload, WITNESS_TYPE_LIVE_EVENT, WITNESS_TYPE_STREAM_CLOSE,
    WITNESS_TYPE_STREAM_WRITE,
};

const FIELD_RUN_ID: u16 = 1;
const FIELD_STEP_ID: u16 = 2;
const FIELD_WORKFLOW_NAME: u16 = 3;
const FIELD_RECORD_KIND: u16 = 4;
const FIELD_STATUS: u16 = 5;
const FIELD_CONTENT_TEXT: u16 = 6;

/// A vector waiting for its draft to be committed.
pub(crate) struct PendingVector {
    pub(crate) id: u64,
    pub(crate) vector: Vec<f32>,
    pub(crate) metadata: VectorMetadata,
}

/// An uncommitted copy of the world.
pub(crate) struct Draft {
    pub(crate) state: LiveWorldState,
    pub(crate) witness_chain: Vec<u8>,
    pub(crate) witness_root: [u8; 32],
    pub(crate) vectors: Vec<PendingVector>,
}

fn summarize_json_short(v: Option<&Value>, max_len: usize) -> String {
    let Some(val) = v else {
        return String::new();
    };
    if let Some(obj) = val.as_object() {
        if let Some(b64) = obj.get("__rvf_bytes_b64").and_then(|x| x.as_str()) {
            // Decode UTF-8 preview if printable
            if let Ok(raw) = BASE64.decode(b64) {
                let s = String::from_utf8_lossy(&raw);
                let cleaned: String = s
                    .chars()
                    .map(|c| if c.is_control() { ' ' } else { c })
                    .take(max_len)
                    .collect();
                return cleaned;
            }
            return format!("[bytes:{}]", b64.len());
        }
    }
    match val {
        Value::String(s) => s.chars().take(max_len).collect(),
        other => other.to_string().chars().take(max_len).collect(),
    }
}

impl Draft {
    pub(crate) fn append_witness(
        &mut self,
        action_payload: &[u8],
        witness_type: u8,
        ts: DateTime<Utc>,
    ) {
        let ts_ns = ts.timestamp_nanos_opt().unwrap_or(0) as u64;
        let entry = encode_chain_entry(&self.witness_root, action_payload, ts_ns, witness_type);
        self.witness_root = chain_entry_hash(&entry);
        self.witness_chain.extend_from_slice(&entry);
    }

    /// Embeds a trace summary; the vector is stored when the draft is committed.
    fn index_trace_vector(
        &mut self,
        run_id: &str,
        step_id: &str,
        workflow_name: &str,
        record_kind: &str,
        status: &str,
        content_text: String,
    ) {
        let vec = LocalHashEmbedder::default().embed(&content_text);
        let vid = self.state.next_vector_id.max(1);
        self.state.next_vector_id = vid + 1;

        let meta = VectorMetadata {
            vector_id: vid,
            delete_record: false,
            fields: vec![
                MetadataEntry {
                    field_id: FIELD_RUN_ID,
                    value: MetadataValue::String(run_id.to_string()),
                },
                MetadataEntry {
                    field_id: FIELD_STEP_ID,
                    value: MetadataValue::String(step_id.to_string()),
                },
                MetadataEntry {
                    field_id: FIELD_WORKFLOW_NAME,
                    value: MetadataValue::String(workflow_name.to_string()),
                },
                MetadataEntry {
                    field_id: FIELD_RECORD_KIND,
                    value: MetadataValue::String(record_kind.to_string()),
                },
                MetadataEntry {
                    field_id: FIELD_STATUS,
                    value: MetadataValue::String(status.to_string()),
                },
                MetadataEntry {
                    field_id: FIELD_CONTENT_TEXT,
                    value: MetadataValue::String(content_text.clone()),
                },
            ],
        };

        self.vectors.push(PendingVector {
            id: vid,
            vector: vec,
            metadata: meta,
        });
        self.state.vector_meta.insert(
            vid,
            LiveVectorMeta {
                vector_id: vid,
                run_id: run_id.to_string(),
                step_id: step_id.to_string(),
                workflow_name: workflow_name.to_string(),
                record_kind: record_kind.to_string(),
                status: status.to_string(),
                content_text,
                created_at: Utc::now(),
            },
        );
    }

    fn release_non_retained_hooks(&mut self, run_id: &str, now: DateTime<Utc>) {
        let to_remove: Vec<(String, String)> = self
            .state
            .hooks
            .iter()
            .filter(|(_, h)| {
                h.run_id == run_id
                    && match h.token_retention_until {
                        Some(until) => until <= now,
                        None => true,
                    }
            })
            .map(|(id, h)| (id.clone(), h.token.clone()))
            .collect();

        for (hook_id, token) in to_remove {
            self.state.hooks.remove(&hook_id);
            if self.state.hook_token_index.get(&token) == Some(&hook_id) {
                self.state.hook_token_index.remove(&token);
            }
        }
    }

    /// Vercel Workflow v5 `events.create()` state transition, applied to the draft.
    ///
    /// A resume that was already recorded returns `allocated: Some(0)` and
    /// leaves the draft unchanged; the caller must not commit it.
    pub(crate) fn create_event(
        &mut self,
        mut input: CreateEventInput,
    ) -> LiveResult<CreateEventOutput> {
        // A JSON `null` reads back as absent, which would change the witnessed bytes.
        input.event_data = input.event_data.filter(|v| !v.is_null());
        // The world's own clock, for what it decides.
        let clock = Utc::now();
        // What it records. The orchestrator carries on from its in-band writes
        // before they land, so they keep the time they were sent with: replay
        // must read the same one.
        let now = match input.in_band {
            Some(true) => input.occurred_at.unwrap_or(clock),
            _ => clock,
        };
        let data = input.event_data.clone().unwrap_or_else(|| json!({}));
        let ev_type = input.event_type.as_str();

        // 1. Handle `run_created`
        if ev_type == "run_created" {
            let run_id = input
                .run_id
                .clone()
                .unwrap_or_else(|| format!("wrun_{}", uuid::Uuid::new_v4().simple()));

            if self.state.runs.contains_key(&run_id) {
                return Err(LiveWorldError::EntityConflict(format!(
                    "Workflow run already exists: {run_id}"
                )));
            }

            let workflow_name = data
                .get("workflowName")
                .and_then(|v| v.as_str())
                .unwrap_or("unknown")
                .to_string();
            let deployment_id = data
                .get("deploymentId")
                .and_then(|v| v.as_str())
                .unwrap_or("rvf")
                .to_string();
            let spec_version = input.spec_version.or(Some(11));

            // Optional atomic startHook check
            let mut created_hook: Option<LiveHook> = None;
            if let Some(sh) = data.get("startHook").and_then(|v| v.as_object()) {
                if let Some(token) = sh.get("token").and_then(|v| v.as_str()) {
                    if self.state.hook_token_index.contains_key(token) {
                        return Err(LiveWorldError::EntityConflict(format!(
                            "Start hook token already active: {token}"
                        )));
                    }
                    let hook_id = sh
                        .get("hookId")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string())
                        .unwrap_or_else(|| format!("hook_{}", uuid::Uuid::new_v4().simple()));
                    let hook = LiveHook {
                        run_id: run_id.clone(),
                        hook_id: hook_id.clone(),
                        token: token.to_string(),
                        owner_id: "rvf-owner".into(),
                        project_id: "rvf-project".into(),
                        environment: "local".into(),
                        metadata: sh.get("metadata").cloned(),
                        is_webhook: sh.get("isWebhook").and_then(|v| v.as_bool()),
                        spec_version,
                        token_retention_until: sh
                            .get("tokenRetentionUntil")
                            .and_then(|v| v.as_str())
                            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                            .map(|d| d.with_timezone(&Utc)),
                        created_at: now,
                    };
                    self.state
                        .hook_token_index
                        .insert(token.to_string(), hook_id.clone());
                    self.state.hooks.insert(hook_id, hook.clone());
                    created_hook = Some(hook);
                }
            }

            let run = LiveRun {
                run_id: run_id.clone(),
                deployment_id,
                status: "pending".into(),
                workflow_name: workflow_name.clone(),
                spec_version,
                execution_context: data.get("executionContext").cloned(),
                input: data.get("input").cloned(),
                output: None,
                error: None,
                attributes: data.get("attributes").cloned(),
                lineage: data.get("lineage").cloned(),
                dynamic_workflow_code: data.get("dynamicWorkflowCode").cloned(),
                encryption_public_key: data
                    .get("encryptionPublicKey")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string()),
                expired_at: None,
                started_at: None,
                completed_at: None,
                created_at: now,
                updated_at: now,
                seq: 1,
                seq_in_band: 1,
            };

            let event = LiveEvent {
                event_id: slot_to_event_id(1),
                run_id: run_id.clone(),
                event_type: "run_created".into(),
                correlation_id: input.correlation_id.clone(),
                event_data: input.event_data.clone(),
                spec_version,
                consumed_through: input.consumed_through,
                created_at: now,
            };

            self.state.runs.insert(run_id.clone(), run.clone());
            self.state
                .events_by_run
                .entry(run_id.clone())
                .or_default()
                .push(event.clone());

            let ev_bytes = serde_json::to_vec(&event)?;
            self.append_witness(&ev_bytes, WITNESS_TYPE_LIVE_EVENT, clock);

            let summary = format!(
                "workflow={workflow_name} | status=pending | input={}",
                summarize_json_short(run.input.as_ref(), 256)
            );
            self.index_trace_vector(
                &run_id,
                "",
                &workflow_name,
                "run_created",
                "pending",
                summary,
            );

            return Ok(CreateEventOutput {
                event,
                run: Some(run),
                step: None,
                hook: created_hook,
                wait: None,
                allocated: Some(1),
            });
        }

        let run_id = input
            .run_id
            .clone()
            .ok_or_else(|| LiveWorldError::BadRequest("runId is required".into()))?;

        // Check if run exists; support resilient `run_started` creating a run if absent
        if !self.state.runs.contains_key(&run_id) {
            if ev_type == "run_started" {
                let workflow_name = data
                    .get("workflowName")
                    .and_then(|v| v.as_str())
                    .unwrap_or("unknown")
                    .to_string();
                let deployment_id = data
                    .get("deploymentId")
                    .and_then(|v| v.as_str())
                    .unwrap_or("rvf")
                    .to_string();
                let run = LiveRun {
                    run_id: run_id.clone(),
                    deployment_id,
                    status: "running".into(),
                    workflow_name: workflow_name.clone(),
                    spec_version: input.spec_version.or(Some(11)),
                    execution_context: data.get("executionContext").cloned(),
                    input: data.get("input").cloned(),
                    output: None,
                    error: None,
                    attributes: data.get("attributes").cloned(),
                    lineage: data.get("lineage").cloned(),
                    dynamic_workflow_code: data.get("dynamicWorkflowCode").cloned(),
                    encryption_public_key: None,
                    expired_at: None,
                    started_at: Some(now),
                    completed_at: None,
                    created_at: now,
                    updated_at: now,
                    seq: 1,
                    seq_in_band: 2,
                };
                let event = LiveEvent {
                    event_id: slot_to_event_id(1),
                    run_id: run_id.clone(),
                    event_type: "run_started".into(),
                    correlation_id: input.correlation_id.clone(),
                    event_data: input.event_data.clone(),
                    spec_version: run.spec_version,
                    consumed_through: input.consumed_through,
                    created_at: now,
                };
                self.state.runs.insert(run_id.clone(), run.clone());
                self.state
                    .events_by_run
                    .entry(run_id.clone())
                    .or_default()
                    .push(event.clone());
                let ev_bytes = serde_json::to_vec(&event)?;
                self.append_witness(&ev_bytes, WITNESS_TYPE_LIVE_EVENT, clock);
                return Ok(CreateEventOutput {
                    event,
                    run: Some(run),
                    step: None,
                    hook: None,
                    wait: None,
                    allocated: Some(1),
                });
            }
            return Err(LiveWorldError::NotFound(format!(
                "Workflow run not found: {run_id}"
            )));
        }

        // 2. Enforce In-Band Writer Fence BEFORE allocating any slot or mutating state!
        let in_band = input.in_band.unwrap_or(false);
        if in_band {
            let expected = input.expected_seq_in_band.ok_or_else(|| {
                LiveWorldError::BadRequest(
                    "expectedSeqInBand is required when inBand is true".into(),
                )
            })?;
            let run = self.state.runs.get(&run_id).unwrap();
            if expected != run.seq_in_band as i64 {
                return Err(LiveWorldError::InBandSuperseded {
                    message: format!(
                        "In-band sequence mismatch for run {run_id}: expected {expected}, actual {}",
                        run.seq_in_band
                    ),
                    seq: run.seq,
                    seq_in_band: run.seq_in_band,
                });
            }
        }

        // 3. Pre-allocation validation guards (never leave a hole in the log!)
        let run_status = self.state.runs.get(&run_id).unwrap().status.clone();
        let workflow_name = self.state.runs.get(&run_id).unwrap().workflow_name.clone();
        let run_spec = self.state.runs.get(&run_id).unwrap().spec_version;

        if ev_type == "step_started" {
            if is_terminal_run_status(&run_status) {
                return Err(LiveWorldError::RunExpired(format!(
                    "Cannot start step on terminal run {run_id} (status={run_status})"
                )));
            }
            let step_id = input.correlation_id.as_deref().ok_or_else(|| {
                LiveWorldError::BadRequest("step_started requires correlationId".into())
            })?;
            if let Some(step) = self
                .state
                .steps_by_run
                .get(&run_id)
                .and_then(|m| m.get(step_id))
            {
                if let Some(retry_after) = step.retry_after {
                    if retry_after > clock {
                        let secs = (retry_after - clock).num_seconds().max(1) as u64;
                        return Err(LiveWorldError::TooEarly {
                            message: format!("Step {step_id} retryAfter not reached yet"),
                            retry_after: secs,
                        });
                    }
                }
            }
        }

        if ev_type == "step_created" {
            let step_id = input.correlation_id.as_deref().ok_or_else(|| {
                LiveWorldError::BadRequest("step_created requires correlationId".into())
            })?;
            if self
                .state
                .steps_by_run
                .get(&run_id)
                .and_then(|m| m.get(step_id))
                .is_some()
            {
                return Err(LiveWorldError::EntityConflict(format!(
                    "Step already exists: {run_id}/{step_id}"
                )));
            }
        }

        if ev_type == "hook_received" {
            // Check `(runId, resumeId)` dedup first
            if let Some(ref resume_id) = input.resume_id {
                let dedup_key = format!("{run_id}:{resume_id}");
                if let Some(existing_event_id) = self.state.hook_resume_dedup.get(&dedup_key) {
                    if let Some(existing_event) = self
                        .state
                        .events_by_run
                        .get(&run_id)
                        .and_then(|evs| evs.iter().find(|e| &e.event_id == existing_event_id))
                        .cloned()
                    {
                        let run = self.state.runs.get(&run_id).cloned();
                        return Ok(CreateEventOutput {
                            event: existing_event,
                            run,
                            step: None,
                            hook: None,
                            wait: None,
                            allocated: Some(0),
                        });
                    }
                }
            }
            if let Some(ref hook_id) = input.correlation_id {
                if !self.state.hooks.contains_key(hook_id) {
                    return Err(LiveWorldError::HookNotFound(format!(
                        "Hook not found: {hook_id}"
                    )));
                }
            }
        }

        // After the resume dedup, so a repeated resume of a finished run still
        // answers with its recorded event.
        let entity_id = input.correlation_id.as_deref().unwrap_or("");
        refuse_after_finish(&Target {
            event_type: ev_type,
            run_status: &run_status,
            step_status: self
                .state
                .steps_by_run
                .get(&run_id)
                .and_then(|m| m.get(entity_id))
                .map(|s| s.status.as_str()),
            wait_status: self
                .state
                .waits_by_run
                .get(&run_id)
                .and_then(|m| m.get(entity_id))
                .map(|w| w.status.as_str()),
        })?;

        // 4. Allocate next 1-based slot & update in-band counter
        let next_slot = {
            let run = self.state.runs.get_mut(&run_id).unwrap();
            run.seq += 1;
            if in_band {
                run.seq_in_band += 1;
            }
            run.updated_at = now;
            run.seq
        };

        let event_id = slot_to_event_id(next_slot);
        let mut final_event_type = ev_type.to_string();
        let mut final_event_data = input.event_data.clone();
        let mut out_run: Option<LiveRun> = None;
        let mut out_step: Option<LiveStep> = None;
        let mut out_hook: Option<LiveHook> = None;
        let mut out_wait: Option<LiveWait> = None;
        let mut pending_vector: Option<(String, String, String, String)> = None; // (step_id, kind, status, text)

        // 5. Apply entity state transition
        match ev_type {
            "run_started" => {
                let run = self.state.runs.get_mut(&run_id).unwrap();
                if !is_terminal_run_status(&run.status) {
                    run.status = "running".into();
                    if run.started_at.is_none() {
                        run.started_at = Some(now);
                    }
                }
                out_run = Some(run.clone());
            }
            "run_completed" => {
                let run = self.state.runs.get_mut(&run_id).unwrap();
                run.status = "completed".into();
                run.output = data.get("output").cloned();
                run.completed_at = Some(now);
                let out_summary = format!(
                    "workflow={} | status=completed | output={}",
                    run.workflow_name,
                    summarize_json_short(run.output.as_ref(), 384)
                );
                out_run = Some(run.clone());
                self.release_non_retained_hooks(&run_id, clock);
                pending_vector = Some((
                    String::new(),
                    "run_summary".into(),
                    "completed".into(),
                    out_summary,
                ));
            }
            "run_failed" => {
                let run = self.state.runs.get_mut(&run_id).unwrap();
                run.status = "failed".into();
                run.error = data.get("error").cloned();
                run.completed_at = Some(now);
                let err_summary = format!(
                    "workflow={} | status=failed | error={}",
                    run.workflow_name,
                    summarize_json_short(run.error.as_ref(), 384)
                );
                out_run = Some(run.clone());
                self.release_non_retained_hooks(&run_id, clock);
                pending_vector = Some((
                    String::new(),
                    "run_error".into(),
                    "failed".into(),
                    err_summary,
                ));
            }
            "run_cancelled" => {
                let run = self.state.runs.get_mut(&run_id).unwrap();
                run.status = "cancelled".into();
                run.completed_at = Some(now);
                out_run = Some(run.clone());
                self.release_non_retained_hooks(&run_id, clock);
            }
            "step_created" => {
                let step_id = input.correlation_id.clone().unwrap();
                let step_name = data
                    .get("stepName")
                    .and_then(|v| v.as_str())
                    .unwrap_or("unknown")
                    .to_string();
                let step = LiveStep {
                    run_id: run_id.clone(),
                    step_id: step_id.clone(),
                    step_name,
                    status: "pending".into(),
                    input: data.get("input").cloned(),
                    output: None,
                    error: None,
                    attempt: 0,
                    started_at: None,
                    completed_at: None,
                    created_at: now,
                    updated_at: now,
                    retry_after: None,
                    spec_version: input.spec_version.or(run_spec),
                };
                self.state
                    .steps_by_run
                    .entry(run_id.clone())
                    .or_default()
                    .insert(step_id, step.clone());
                out_step = Some(step);
            }
            "step_started" => {
                let step_id = input.correlation_id.clone().unwrap();
                let steps = self.state.steps_by_run.entry(run_id.clone()).or_default();
                let step = steps.entry(step_id.clone()).or_insert_with(|| LiveStep {
                    run_id: run_id.clone(),
                    step_id: step_id.clone(),
                    step_name: data
                        .get("stepName")
                        .and_then(|v| v.as_str())
                        .unwrap_or("unknown")
                        .to_string(),
                    status: "pending".into(),
                    input: data.get("input").cloned(),
                    output: None,
                    error: None,
                    attempt: 0,
                    started_at: None,
                    completed_at: None,
                    created_at: now,
                    updated_at: now,
                    retry_after: None,
                    spec_version: input.spec_version.or(run_spec),
                });
                step.status = "running".into();
                step.attempt += 1;
                if step.started_at.is_none() {
                    step.started_at = Some(now);
                }
                step.retry_after = None;
                step.updated_at = now;
                out_step = Some(step.clone());
            }
            "step_completed" => {
                let step_id = input.correlation_id.clone().unwrap_or_default();
                if let Some(step) = self
                    .state
                    .steps_by_run
                    .entry(run_id.clone())
                    .or_default()
                    .get_mut(&step_id)
                {
                    step.status = "completed".into();
                    step.output = data.get("result").or_else(|| data.get("output")).cloned();
                    step.completed_at = Some(now);
                    step.updated_at = now;
                    let text = format!(
                        "workflow={} | step={} | status=completed | attempt={} | output={}",
                        workflow_name,
                        step.step_name,
                        step.attempt,
                        summarize_json_short(step.output.as_ref(), 384)
                    );
                    out_step = Some(step.clone());
                    pending_vector =
                        Some((step_id, "step_output".into(), "completed".into(), text));
                }
            }
            "step_failed" => {
                let step_id = input.correlation_id.clone().unwrap_or_default();
                if let Some(step) = self
                    .state
                    .steps_by_run
                    .entry(run_id.clone())
                    .or_default()
                    .get_mut(&step_id)
                {
                    step.status = "failed".into();
                    step.error = data.get("error").cloned();
                    step.completed_at = Some(now);
                    step.updated_at = now;
                    let text = format!(
                        "workflow={} | step={} | status=failed | attempt={} | error={}",
                        workflow_name,
                        step.step_name,
                        step.attempt,
                        summarize_json_short(step.error.as_ref(), 384)
                    );
                    out_step = Some(step.clone());
                    pending_vector = Some((step_id, "step_error".into(), "failed".into(), text));
                }
            }
            "step_retrying" => {
                let step_id = input.correlation_id.clone().unwrap_or_default();
                if let Some(step) = self
                    .state
                    .steps_by_run
                    .entry(run_id.clone())
                    .or_default()
                    .get_mut(&step_id)
                {
                    step.status = "pending".into();
                    step.error = data.get("error").cloned();
                    step.retry_after = data
                        .get("retryAfter")
                        .and_then(|v| v.as_str())
                        .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                        .map(|d| d.with_timezone(&Utc));
                    step.updated_at = now;
                    out_step = Some(step.clone());
                }
            }
            "hook_created" => {
                let hook_id = input
                    .correlation_id
                    .clone()
                    .unwrap_or_else(|| format!("hook_{}", uuid::Uuid::new_v4().simple()));
                let token = data
                    .get("token")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();

                let force_claim = data
                    .get("forceClaim")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);

                if let Some(existing_hook_id) = self.state.hook_token_index.get(&token).cloned() {
                    if force_claim {
                        self.state.hooks.remove(&existing_hook_id);
                        self.state.hook_token_index.remove(&token);
                    } else {
                        // Spec v5: token collision writes a `hook_conflict` event instead of throwing!
                        final_event_type = "hook_conflict".into();
                        final_event_data = Some(json!({ "token": token }));
                    }
                }

                if final_event_type == "hook_created" {
                    let hook = LiveHook {
                        run_id: run_id.clone(),
                        hook_id: hook_id.clone(),
                        token: token.clone(),
                        owner_id: "rvf-owner".into(),
                        project_id: "rvf-project".into(),
                        environment: "local".into(),
                        metadata: data.get("metadata").cloned(),
                        is_webhook: data.get("isWebhook").and_then(|v| v.as_bool()),
                        spec_version: input.spec_version.or(run_spec),
                        token_retention_until: data
                            .get("tokenRetentionUntil")
                            .and_then(|v| v.as_str())
                            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                            .map(|d| d.with_timezone(&Utc)),
                        created_at: now,
                    };
                    self.state.hook_token_index.insert(token, hook_id.clone());
                    self.state.hooks.insert(hook_id, hook.clone());
                    out_hook = Some(hook);
                }
            }
            "hook_received" => {
                if let Some(ref resume_id) = input.resume_id {
                    self.state
                        .hook_resume_dedup
                        .insert(format!("{run_id}:{resume_id}"), event_id.clone());
                }
                let text = format!(
                    "workflow={} | hook_received | correlation={} | payload={}",
                    workflow_name,
                    input.correlation_id.as_deref().unwrap_or(""),
                    summarize_json_short(data.get("payload"), 256)
                );
                pending_vector = Some((
                    input.correlation_id.clone().unwrap_or_default(),
                    "hook_payload".into(),
                    "received".into(),
                    text,
                ));
            }
            "hook_disposed" => {
                if let Some(ref hook_id) = input.correlation_id {
                    if let Some(removed) = self.state.hooks.remove(hook_id) {
                        if self.state.hook_token_index.get(&removed.token) == Some(hook_id) {
                            self.state.hook_token_index.remove(&removed.token);
                        }
                    }
                }
            }
            "wait_created" => {
                let wait_id = input
                    .correlation_id
                    .clone()
                    .unwrap_or_else(|| format!("wait_{}", uuid::Uuid::new_v4().simple()));
                let wait = LiveWait {
                    wait_id: wait_id.clone(),
                    run_id: run_id.clone(),
                    status: "waiting".into(),
                    resume_at: data
                        .get("resumeAt")
                        .and_then(|v| v.as_str())
                        .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                        .map(|d| d.with_timezone(&Utc)),
                    completed_at: None,
                    created_at: now,
                    updated_at: now,
                };
                self.state
                    .waits_by_run
                    .entry(run_id.clone())
                    .or_default()
                    .insert(wait_id, wait.clone());
                out_wait = Some(wait);
            }
            "wait_completed" => {
                let wait_id = input.correlation_id.clone().unwrap_or_default();
                if let Some(wait) = self
                    .state
                    .waits_by_run
                    .entry(run_id.clone())
                    .or_default()
                    .get_mut(&wait_id)
                {
                    wait.status = "completed".into();
                    wait.completed_at = Some(now);
                    wait.updated_at = now;
                    out_wait = Some(wait.clone());
                }
            }
            "attr_set" => {
                let run = self.state.runs.get_mut(&run_id).unwrap();
                let mut attrs = run
                    .attributes
                    .as_ref()
                    .and_then(|v| v.as_object())
                    .cloned()
                    .unwrap_or_default();
                if let Some(changes) = data.get("changes").and_then(|v| v.as_array()) {
                    for entry in changes {
                        if let Some(k) = entry.get("key").and_then(|v| v.as_str()) {
                            let val = entry.get("value").cloned().unwrap_or(Value::Null);
                            if val.is_null() {
                                attrs.remove(k);
                            } else {
                                attrs.insert(k.to_string(), val);
                            }
                        }
                    }
                } else if let Some(changes) = data.get("attributes").and_then(|v| v.as_object()) {
                    for (k, v) in changes {
                        if v.is_null() {
                            attrs.remove(k);
                        } else {
                            attrs.insert(k.clone(), v.clone());
                        }
                    }
                }
                run.attributes = Some(Value::Object(attrs));
                out_run = Some(run.clone());
            }
            _ => {}
        }

        let event = LiveEvent {
            event_id,
            run_id: run_id.clone(),
            event_type: final_event_type,
            correlation_id: input.correlation_id,
            event_data: final_event_data,
            spec_version: input.spec_version.or(run_spec),
            consumed_through: input.consumed_through,
            created_at: now,
        };

        self.state
            .events_by_run
            .entry(run_id.clone())
            .or_default()
            .push(event.clone());

        // Extend live SHAKE-256 witness chain on EVERY event!
        let ev_bytes = serde_json::to_vec(&event)?;
        self.append_witness(&ev_bytes, WITNESS_TYPE_LIVE_EVENT, clock);

        // Live-embed semantic vector into `.rvf` VEC/INDEX + DiskANN!
        if let Some((step_id, kind, status, text)) = pending_vector {
            self.index_trace_vector(&run_id, &step_id, &workflow_name, &kind, &status, text);
        }

        Ok(CreateEventOutput {
            event,
            run: out_run,
            step: out_step,
            hook: out_hook,
            wait: out_wait,
            allocated: Some(1),
        })
    }

    /// Appends a chunk. Returns its index and whether the draft changed: a
    /// closed stream ignores writes.
    pub(crate) fn stream_write(
        &mut self,
        run_id: &str,
        name: &str,
        data_b64: String,
    ) -> LiveResult<(usize, bool)> {
        let now = Utc::now();
        let stream = stream_entry(&mut self.state, run_id, name);
        if stream.closed {
            return Ok((stream.chunks.len(), false));
        }
        let index = stream.chunks.len();
        let chunk = LiveStreamChunk {
            index,
            data_b64,
            eof: false,
            created_at: now,
        };
        let payload = stream_write_payload(stream, &chunk)?;
        stream.chunks.push(chunk);
        self.append_witness(&payload, WITNESS_TYPE_STREAM_WRITE, now);
        Ok((index, true))
    }

    /// Closes a stream. Returns whether the draft changed.
    pub(crate) fn stream_close(&mut self, run_id: &str, name: &str) -> LiveResult<bool> {
        let stream = stream_entry(&mut self.state, run_id, name);
        if stream.closed {
            return Ok(false);
        }
        stream.closed = true;
        let payload = stream_close_payload(stream)?;
        self.append_witness(&payload, WITNESS_TYPE_STREAM_CLOSE, Utc::now());
        Ok(true)
    }
}

fn stream_entry<'a>(state: &'a mut LiveWorldState, run_id: &str, name: &str) -> &'a mut LiveStream {
    state
        .streams
        .entry(format!("{run_id}::{name}"))
        .or_insert_with(|| LiveStream {
            run_id: run_id.to_string(),
            name: name.to_string(),
            closed: false,
            chunks: Vec::new(),
        })
}
