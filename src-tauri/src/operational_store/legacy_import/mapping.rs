use super::{sha256, Collected, Divergence, ImportRecord};
use crate::config::AgentHarness;
use crate::delivery_retry::{self, DeliveryRetryRecord};
use crate::error::AppError;
use crate::execution::{self, ExecutionState};
use crate::handoff::HandoffRecord;
use crate::limits;
use crate::multi_agent::MultiAgentRun;
use crate::runplan::{RunPhaseStatus, RunPlan};
use serde::{de::DeserializeOwned, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};

const DELIVERY_MAX_BYTES: u64 = 2 * 1024 * 1024;

struct SnapshotKind {
    key: &'static str,
    legacy_path: &'static str,
    max_bytes: u64,
}

const RUN_PLAN: SnapshotKind = SnapshotKind {
    key: "run_plan",
    legacy_path: ".loopdeck/run-plan.yaml",
    max_bytes: limits::RUN_PLAN_MAX_BYTES,
};
const EXECUTION: SnapshotKind = SnapshotKind {
    key: "execution",
    legacy_path: ".loopdeck/execution.yaml",
    max_bytes: limits::EXECUTION_MAX_BYTES,
};
const HANDOFF: SnapshotKind = SnapshotKind {
    key: "delivery_handoff",
    legacy_path: ".loopdeck/handoff.yaml",
    max_bytes: DELIVERY_MAX_BYTES,
};
const RETRY: SnapshotKind = SnapshotKind {
    key: "delivery_retry",
    legacy_path: ".loopdeck/delivery-retry.yaml",
    max_bytes: DELIVERY_MAX_BYTES,
};

struct Source {
    kind: &'static str,
    path: String,
    hash: String,
    text: String,
}

impl Source {
    fn new(kind: &'static str, path: String, text: String) -> Self {
        Self {
            kind,
            path,
            hash: sha256(text.as_bytes()),
            text,
        }
    }

    fn record(
        &self,
        kind: &'static str,
        id: String,
        synthetic: bool,
        payload: Value,
    ) -> ImportRecord {
        ImportRecord {
            kind,
            id,
            source_kind: self.kind,
            source_path: self.path.clone(),
            source_hash: self.hash.clone(),
            synthetic,
            payload,
        }
    }

    fn provenance(&self) -> Value {
        json!({"kind": self.kind, "path": self.path, "sha256": self.hash})
    }
}

type RecordsById = BTreeMap<String, ImportRecord>;

pub(super) fn collect(
    project: &Path,
    current: &BTreeMap<String, String>,
) -> Result<Collected, AppError> {
    let mut collected = Collected {
        records: Vec::new(),
        divergences: Vec::new(),
    };
    let mut phases = RecordsById::new();
    let mut sessions = RecordsById::new();

    if let Some((source, plan)) = select_yaml(
        project,
        &RUN_PLAN,
        current,
        Source::yaml::<RunPlan>,
        |_| None,
        &mut collected.divergences,
    )? {
        map_plan(
            &mut collected.records,
            &mut phases,
            &mut sessions,
            &source,
            &plan,
        )?;
    }

    if let Some((source, state)) = select_yaml(
        project,
        &EXECUTION,
        current,
        Source::execution,
        |state| Some(state.revision),
        &mut collected.divergences,
    )? {
        map_execution(&mut collected.records, &mut phases, &source, &state)?;
    }

    map_interactive(project, &mut collected.records, &mut sessions)?;
    map_multi_agent(project, &mut collected.records, &mut phases, &mut sessions)?;
    map_delivery(project, current, &mut collected)?;
    collected.records.extend(phases.into_values());
    collected.records.extend(sessions.into_values());
    Ok(collected)
}

fn malformed(path: &str, format: &str, error: impl std::fmt::Display) -> AppError {
    AppError::OperationalStore(format!("invalid {format} at {path}: {error}"))
}

impl Source {
    fn yaml<T: DeserializeOwned>(&self) -> Result<T, AppError> {
        serde_yaml::from_str(&self.text).map_err(|error| malformed(&self.path, "YAML", error))
    }

    fn execution(&self) -> Result<ExecutionState, AppError> {
        let state: ExecutionState = self.yaml()?;
        execution::check_schema_version(state.schema_version, &self.path)?;
        Ok(state)
    }

    fn snapshot<T: Serialize>(&self, id: &str, snapshot: &T) -> Result<ImportRecord, AppError> {
        let yaml = serde_yaml::to_string(snapshot)?;
        let payload = if yaml == self.text {
            json!({"yaml": yaml})
        } else {
            json!({"yaml": yaml, "source_yaml": self.text})
        };
        Ok(self.record("snapshot", id.into(), false, payload))
    }

    fn json_value(&self, value: impl Serialize) -> Result<Value, AppError> {
        serde_json::to_value(value).map_err(|error| {
            AppError::OperationalStore(format!("could not encode {} as JSON: {error}", self.path))
        })
    }

    fn json_lines(&self) -> impl Iterator<Item = Result<(usize, &str, Value), AppError>> {
        self.text.lines().enumerate().filter_map(|(index, line)| {
            if line.trim().is_empty() {
                return None;
            }
            Some(
                serde_json::from_str::<Value>(line)
                    .map(|value| (index + 1, line, value))
                    .map_err(|error| {
                        malformed(&self.path, "JSONL", format!("line {}: {error}", index + 1))
                    }),
            )
        })
    }
}

fn existing_path(project: &Path, relative: &str) -> Result<Option<PathBuf>, AppError> {
    match project.join(relative).symlink_metadata() {
        Ok(_) => crate::paths::resolve_within(project, relative, true).map(Some),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

fn read_source(
    project: &Path,
    relative: &str,
    kind: &'static str,
    max_bytes: u64,
) -> Result<Option<Source>, AppError> {
    let Some(path) = existing_path(project, relative)? else {
        return Ok(None);
    };
    if !path.is_file() {
        return Err(AppError::InvalidPath(format!(
            "{} is not a file",
            path.display()
        )));
    }
    let path_label = project.join(relative).display().to_string();
    let mut bytes = Vec::new();
    fs::File::open(path)?
        .take(max_bytes + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > max_bytes {
        return Err(AppError::Limit(format!(
            "{path_label} exceeds {max_bytes} bytes"
        )));
    }
    let text = String::from_utf8(bytes).map_err(|error| malformed(&path_label, "UTF-8", error))?;
    Ok(Some(Source::new(kind, path_label, text)))
}

fn recover_execution_source(project: &Path, primary: Source) -> Result<Source, AppError> {
    if primary.yaml::<ExecutionState>().is_ok() {
        return Ok(primary);
    }
    let backup = read_source(
        project,
        ".loopdeck/execution.yaml.bak",
        "legacy_yaml",
        limits::EXECUTION_MAX_BYTES,
    )?;
    Ok(backup
        .filter(|source| source.execution().is_ok())
        .unwrap_or(primary))
}

fn select_yaml<T: PartialEq + Serialize>(
    project: &Path,
    snapshot: &SnapshotKind,
    current: &BTreeMap<String, String>,
    parse: impl Fn(&Source) -> Result<T, AppError>,
    revision: impl Fn(&T) -> Option<u64>,
    divergences: &mut Vec<Divergence>,
) -> Result<Option<(Source, T)>, AppError> {
    let kind = snapshot.key;
    let current = current.get(kind);
    let legacy = read_source(
        project,
        snapshot.legacy_path,
        "legacy_yaml",
        snapshot.max_bytes,
    )
    .and_then(|source| {
        source
            .map(|source| {
                let source = if kind == EXECUTION.key && current.is_none() {
                    recover_execution_source(project, source)?
                } else {
                    source
                };
                let value = parse(&source)?;
                Ok((source, value))
            })
            .transpose()
    });
    let Some(contents) = current else {
        return legacy;
    };

    let source = Source::new(
        "sqlite",
        format!("operational_documents/{kind}"),
        contents.clone(),
    );
    let selected = parse(&source)?;
    match legacy {
        Ok(Some((legacy_source, legacy_value))) => {
            let detail = if selected != legacy_value {
                let mut fields = Vec::new();
                differing_fields(
                    Some(&source.json_value(&selected)?),
                    Some(&legacy_source.json_value(&legacy_value)?),
                    "",
                    &mut fields,
                );
                Some(format!(
                    "SQLite selected. Different fields: {}",
                    fields.join(", ")
                ))
            } else if serde_yaml::from_str::<serde_yaml::Value>(&source.text).ok()
                != serde_yaml::from_str::<serde_yaml::Value>(&legacy_source.text).ok()
            {
                Some("SQLite selected. Source YAML differs outside the typed projection.".into())
            } else {
                None
            };
            if let Some(detail) = detail {
                divergences.push(Divergence {
                    kind: kind.into(),
                    sqlite_source: source.path.clone(),
                    legacy_path: legacy_source.path.clone(),
                    sqlite_revision: revision(&selected),
                    legacy_revision: revision(&legacy_value),
                    detail,
                });
            }
        }
        Err(error) => {
            divergences.push(Divergence {
                kind: kind.into(),
                sqlite_source: source.path.clone(),
                legacy_path: project.join(snapshot.legacy_path).display().to_string(),
                sqlite_revision: revision(&selected),
                legacy_revision: None,
                detail: format!("SQLite selected. Legacy snapshot could not be read: {error}"),
            });
        }
        _ => {}
    }
    Ok(Some((source, selected)))
}

fn differing_fields(
    current: Option<&Value>,
    legacy: Option<&Value>,
    path: &str,
    fields: &mut Vec<String>,
) {
    const MAX_FIELDS: usize = 20;
    if current == legacy || fields.len() > MAX_FIELDS {
        return;
    }
    if fields.len() == MAX_FIELDS {
        fields.push("…".into());
        return;
    }
    match (current, legacy) {
        (Some(Value::Object(current)), Some(Value::Object(legacy))) => {
            for key in current
                .keys()
                .chain(legacy.keys().filter(|key| !current.contains_key(*key)))
            {
                let escaped = key.replace('~', "~0").replace('/', "~1");
                let child = format!("{path}/{escaped}");
                differing_fields(current.get(key), legacy.get(key), &child, fields);
            }
        }
        (Some(Value::Array(current)), Some(Value::Array(legacy)))
            if current.len() == legacy.len() =>
        {
            for (index, (left, right)) in current.iter().zip(legacy).enumerate() {
                differing_fields(Some(left), Some(right), &format!("{path}/{index}"), fields);
            }
        }
        _ => fields.push(if path.is_empty() {
            "/".into()
        } else {
            path.into()
        }),
    }
}

fn phase_record<'a>(phases: &'a mut RecordsById, phase_id: &str, source: &Source) -> &'a mut Value {
    &mut phases
        .entry(phase_id.into())
        .or_insert_with(|| {
            source.record(
                "phase",
                phase_id.into(),
                false,
                json!({"process_status": "unknown"}),
            )
        })
        .payload
}

fn map_plan(
    records: &mut Vec<ImportRecord>,
    phases: &mut RecordsById,
    sessions: &mut RecordsById,
    source: &Source,
    plan: &RunPlan,
) -> Result<(), AppError> {
    records.push(source.snapshot("run_plan", plan)?);
    records.push(source.record(
        "run",
        plan.id.clone(),
        false,
        json!({"kind": "queued", "process_status": "unknown", "snapshot": "run_plan"}),
    ));
    for phase in &plan.phases {
        let phase_id = &phase.execution_id;
        phase_record(phases, phase_id, source)["run_plan"] = json!({
            "run_id": plan.id,
            "phase": source.json_value(phase)?,
            "source": source.provenance(),
        });
        for provider_id in [
            phase.session_id.as_deref(),
            phase.resume_session_id.as_deref(),
        ]
        .into_iter()
        .flatten()
        {
            record_session(
                sessions,
                source,
                provider_id,
                "claude",
                json!({"run_id": plan.id, "phase_id": phase_id}),
            );
        }
        if phase.worktree_branch.is_some() || phase.status == RunPhaseStatus::Delivered {
            records.push(source.record(
                "delivery_evidence",
                evidence_id("run_plan", &[&plan.id, phase_id]),
                false,
                json!({
                    "kind": "run_plan", "run_id": plan.id, "phase_id": phase_id,
                    "worktree": phase.worktree_path, "branch": phase.worktree_branch,
                    "recorded_status": phase.status, "park_payload": phase.park_payload,
                }),
            ));
        }
    }
    Ok(())
}

fn map_execution(
    records: &mut Vec<ImportRecord>,
    phases: &mut RecordsById,
    source: &Source,
    state: &ExecutionState,
) -> Result<(), AppError> {
    records.push(source.snapshot("execution", state)?);
    let mut by_phase = BTreeMap::<&str, Value>::new();
    if let Some(active) = &state.current {
        by_phase
            .entry(&active.id)
            .or_insert_with(|| empty_execution(source))["current"] = source.json_value(active)?;
        if let Some(delivery) = &active.delivery {
            records.push(source.record(
                "delivery_evidence",
                evidence_id(
                    "execution_current",
                    &[&active.id, &active.attempt.to_string()],
                ),
                false,
                json!({"kind": "execution_current", "phase_id": active.id, "delivery": delivery}),
            ));
        }
    }
    for queued in &state.queue {
        append(
            &mut by_phase
                .entry(&queued.id)
                .or_insert_with(|| empty_execution(source))["queue"],
            source.json_value(queued)?,
        );
    }
    for history in &state.history {
        append(
            &mut by_phase
                .entry(&history.id)
                .or_insert_with(|| empty_execution(source))["history"],
            source.json_value(history)?,
        );
        if history.git.is_some() || history.delivery.is_some() {
            records.push(source.record(
                "delivery_evidence",
                evidence_id(
                    "execution_history",
                    &[
                        &history.id,
                        &history.attempt.to_string(),
                        &history.completed_at.to_rfc3339(),
                    ],
                ),
                false,
                json!({
                    "kind": "execution_history", "phase_id": history.id, "outcome": history.outcome,
                    "git": history.git, "delivery": history.delivery,
                }),
            ));
        }
    }
    for (id, evidence) in by_phase {
        phase_record(phases, id, source)["execution"] = evidence;
    }
    Ok(())
}

fn empty_execution(source: &Source) -> Value {
    json!({"source": source.provenance(), "queue": [], "history": []})
}

fn append(value: &mut Value, item: Value) {
    if let Value::Array(items) = value {
        items.push(item);
    }
}

fn evidence_id(kind: &str, parts: &[&str]) -> String {
    let mut hash_input = String::new();
    for part in parts {
        hash_input.push_str(&format!("{}:{part}", part.len()));
    }
    format!("{kind}-{}", sha256(hash_input.as_bytes()))
}

fn list_names(project: &Path, relative: &str) -> Result<Vec<(String, fs::FileType)>, AppError> {
    let Some(directory) = existing_path(project, relative)? else {
        return Ok(Vec::new());
    };
    let mut entries = Vec::new();
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        if let Ok(name) = entry.file_name().into_string() {
            entries.push((name, entry.file_type()?));
        }
    }
    entries.sort_unstable_by(|left, right| left.0.cmp(&right.0));
    Ok(entries)
}

fn record_session(
    sessions: &mut RecordsById,
    source: &Source,
    provider_id: &str,
    default_provider: &str,
    mut observation: Value,
) {
    if provider_id.is_empty() {
        return;
    }
    let id = if provider_id.starts_with("codex:") || provider_id.starts_with("claude:") {
        provider_id.to_owned()
    } else {
        format!("{default_provider}:{provider_id}")
    };
    let record = sessions.entry(id.clone()).or_insert_with(|| {
        source.record(
            "session",
            id,
            false,
            json!({
                "status": "unknown", "observations": [],
            }),
        )
    });
    observation["provider_session_id"] = json!(provider_id);
    observation["source"] = source.provenance();
    if let Some(observations) = record.payload["observations"].as_array_mut() {
        if !observations.contains(&observation) {
            observations.push(observation);
        }
    }
}

fn map_interactive(
    project: &Path,
    records: &mut Vec<ImportRecord>,
    sessions: &mut RecordsById,
) -> Result<(), AppError> {
    for (name, file_type) in list_names(project, ".loopdeck/sessions")? {
        if !(name == "active.jsonl" || (name.starts_with("archive-") && name.ends_with(".jsonl"))) {
            continue;
        }
        if !(file_type.is_file() || file_type.is_symlink()) {
            continue;
        }
        let path = format!(".loopdeck/sessions/{name}");
        let Some(source) =
            read_source(project, &path, "legacy_jsonl", limits::TRANSCRIPT_MAX_BYTES)?
        else {
            continue;
        };
        let run_id = evidence_id("legacy-interactive", &[&project.to_string_lossy(), &name]);
        records.push(source.record(
            "run",
            run_id.clone(),
            true,
            json!({"kind": "interactive", "status": "unknown", "archived": name != "active.jsonl"}),
        ));
        let mut line_count = 0;
        let mut provider_ids = BTreeSet::new();
        for line in source.json_lines() {
            let (_, _, value) = line?;
            line_count += 1;
            if let Some(id) = value["session_id"].as_str() {
                provider_ids.insert(id.to_owned());
            }
        }
        for provider_id in provider_ids {
            record_session(
                sessions,
                &source,
                &provider_id,
                "claude",
                json!({"run_id": run_id}),
            );
        }
        records.push(transcript_record(&source, &run_id, None, line_count));
    }
    Ok(())
}

fn map_multi_agent(
    project: &Path,
    records: &mut Vec<ImportRecord>,
    phases: &mut RecordsById,
    sessions: &mut RecordsById,
) -> Result<(), AppError> {
    for (directory, file_type) in list_names(project, ".loopdeck/agent-runs")? {
        if !file_type.is_dir() || uuid::Uuid::parse_str(&directory).is_err() {
            continue;
        }
        let folder = format!(".loopdeck/agent-runs/{directory}");
        let Some(source) = read_source(
            project,
            &format!("{folder}/manifest.json"),
            "legacy_json",
            limits::SPEC_MAX_BYTES,
        )?
        else {
            continue;
        };
        let manifest: MultiAgentRun = serde_json::from_str(&source.text)
            .map_err(|error| malformed(&source.path, "multi-agent manifest", error))?;
        if manifest.id != directory {
            return Err(malformed(
                &source.path,
                "multi-agent manifest",
                "run ID does not match its directory",
            ));
        }
        let manifest_payload: Value = serde_json::from_str(&source.text)
            .map_err(|error| malformed(&source.path, "multi-agent manifest", error))?;
        records.push(source.record(
            "run", manifest.id.clone(), false,
            json!({"kind": "multi_agent", "process_status": "unknown", "manifest": manifest_payload}),
        ));
        if let Some(phase_id) = manifest.loop_id.as_deref() {
            let phase = phase_record(phases, phase_id, &source);
            if phase.get("multi_agent").is_none() {
                phase["multi_agent"] = json!([]);
            }
            append(
                &mut phase["multi_agent"],
                json!({"run_id": manifest.id, "source": source.provenance()}),
            );
        }
        for (name, file_type) in list_names(project, &folder)? {
            let Some(agent_id) = name.strip_suffix(".jsonl") else {
                continue;
            };
            if !file_type.is_file() || uuid::Uuid::parse_str(agent_id).is_err() {
                continue;
            }
            let Some(transcript) = read_source(
                project,
                &format!("{folder}/{name}"),
                "legacy_jsonl",
                limits::TRANSCRIPT_MAX_BYTES,
            )?
            else {
                continue;
            };
            let provider = match manifest
                .sub_runs
                .iter()
                .find(|sub| sub.agent_id == agent_id)
                .map(|sub| sub.harness)
            {
                Some(AgentHarness::Codex) => "codex",
                _ => "claude",
            };
            map_multi_transcript(
                records,
                sessions,
                &manifest.id,
                agent_id,
                provider,
                &transcript,
            )?;
        }
    }
    Ok(())
}

fn map_multi_transcript(
    records: &mut Vec<ImportRecord>,
    sessions: &mut RecordsById,
    run_id: &str,
    agent_id: &str,
    provider: &str,
    source: &Source,
) -> Result<(), AppError> {
    let mut line_count = 0;
    let mut provider_ids = BTreeSet::new();
    let mut decisions = BTreeMap::new();
    for line in source.json_lines() {
        let (line_number, raw, event) = line?;
        line_count += 1;
        if let Some(id) = event["session_id"].as_str() {
            provider_ids.insert(id.to_owned());
        }
        if let Some((request_id, pending)) = event_request(&event) {
            decisions.insert(request_id.to_owned(), (line_number, raw, event, pending));
        }
    }
    for id in provider_ids {
        record_session(
            sessions,
            source,
            &id,
            provider,
            json!({"run_id": run_id, "agent_id": agent_id}),
        );
    }
    for (request_id, (line_number, raw, event, pending)) in decisions {
        let id = if pending {
            evidence_id("pending-decision", &[run_id, agent_id, &request_id])
        } else {
            evidence_id("legacy-decision", &[run_id, agent_id, raw])
        };
        records.push(source.record(
            "decision",
            id,
            !pending,
            json!({
                "run_id": run_id, "agent_id": agent_id, "request_id": request_id,
                "status": if pending { "unknown" } else { "resolved" },
                "line_number": line_number, "event": event,
            }),
        ));
    }
    records.push(transcript_record(
        source,
        run_id,
        Some(agent_id),
        line_count,
    ));
    Ok(())
}

fn event_request(event: &Value) -> Option<(&str, bool)> {
    let pending = match event["type"].as_str()? {
        "ask_user_question" => true,
        "permission_request" | "plan_approval" => match event["decision"].as_str()? {
            "pending" => true,
            "allow" | "deny" | "auto-allow" => false,
            _ => return None,
        },
        _ => return None,
    };
    let request_id = event["request_id"].as_str()?;
    (!request_id.is_empty()).then_some((request_id, pending))
}

fn transcript_record(
    source: &Source,
    run_id: &str,
    agent_id: Option<&str>,
    line_count: usize,
) -> ImportRecord {
    source.record(
        "transcript",
        evidence_id("transcript", &[run_id, agent_id.unwrap_or("")]),
        false,
        json!({"run_id": run_id, "agent_id": agent_id, "line_count": line_count, "jsonl": source.text}),
    )
}

fn map_delivery(
    project: &Path,
    current: &BTreeMap<String, String>,
    collected: &mut Collected,
) -> Result<(), AppError> {
    if let Some((source, handoff)) = select_yaml(
        project,
        &HANDOFF,
        current,
        Source::yaml::<HandoffRecord>,
        |_| None,
        &mut collected.divergences,
    )? {
        collected.records.push(source.record(
            "delivery_evidence",
            evidence_id("handoff", &[&handoff.delivered_branch, &handoff.pr_url]),
            false,
            json!({"kind": "handoff", "handoff": handoff}),
        ));
    }
    if let Some((source, retries)) = select_yaml(
        project,
        &RETRY,
        current,
        |source| {
            delivery_retry::parse_records(Some(&source.text))
                .map_err(|error| malformed(&source.path, "delivery retry YAML", error))
        },
        |_: &Vec<DeliveryRetryRecord>| None,
        &mut collected.divergences,
    )? {
        for retry in retries {
            collected.records.push(source.record(
                "delivery_evidence",
                evidence_id(
                    "delivery_retry",
                    &[&retry.branch, &retry.recorded_at.to_rfc3339()],
                ),
                false,
                json!({"kind": "delivery_retry", "retry": retry}),
            ));
        }
    }
    Ok(())
}
