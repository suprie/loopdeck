use super::adjudication::ReviewVerdict;
use super::RunPlan;
use crate::error::AppError;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

pub(crate) const ARTIFACT_FILE: &str = "artifact.md";
pub(crate) const APPROVED_FILE: &str = "approved.md";
pub(crate) const REVIEW_MARKER: &str = "**Review:**";
pub(crate) const RATIONALE_MARKER: &str = "**Rationale:**";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum RunPhaseKind {
    #[default]
    CodeBranch,
    Doc,
    Content,
    ReviewGate,
}

impl RunPhaseKind {
    pub(crate) fn is_code(&self) -> bool {
        *self == Self::CodeBranch
    }

    pub(crate) fn is_author(&self) -> bool {
        matches!(self, Self::Doc | Self::Content)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct PhasePipeline {
    pub execution_id: String,
    pub phase_kind: RunPhaseKind,
    #[serde(default)]
    pub review_phase_id: Option<String>,
}

pub(crate) fn apply_phase_pipelines(
    plan: &mut RunPlan,
    configured: Vec<PhasePipeline>,
) -> Result<(), AppError> {
    let mut seen = HashSet::new();
    for pipeline in configured {
        let phase = plan
            .phases
            .iter_mut()
            .find(|phase| phase.execution_id == pipeline.execution_id)
            .ok_or_else(|| {
                AppError::RunPlan(format!(
                    "pipeline references phase {:?}, which is not part of this plan",
                    pipeline.execution_id
                ))
            })?;
        if !seen.insert(pipeline.execution_id) {
            return Err(AppError::RunPlan(format!(
                "phase {:?} has more than one pipeline configuration",
                phase.execution_id
            )));
        }
        phase.phase_kind = pipeline.phase_kind;
        phase.review_phase_id = pipeline.review_phase_id;
    }

    let gates: HashMap<String, String> = review_gates(plan)?
        .into_iter()
        .map(|(author, gate)| (author.to_owned(), gate.to_owned()))
        .collect();
    if gates.is_empty() {
        return Ok(());
    }
    for phase in &mut plan.phases {
        if let Some(author) = &phase.review_phase_id {
            if !phase.depends_on.contains(author) {
                phase.depends_on.push(author.clone());
            }
        }
        for dependency in &mut phase.depends_on {
            if let Some(gate) = gates
                .get(dependency)
                .filter(|gate| **gate != phase.execution_id)
            {
                dependency.clone_from(gate);
            }
        }
        let mut unique = HashSet::new();
        phase.depends_on.retain(|id| unique.insert(id.clone()));
    }
    Ok(())
}

pub(crate) fn validate_phase_pipelines(plan: &RunPlan) -> Result<(), AppError> {
    let gates = review_gates(plan)?;
    for phase in &plan.phases {
        if let Some(author) = &phase.review_phase_id {
            if !phase.depends_on.contains(author) {
                return Err(AppError::RunPlan(format!(
                    "review gate {:?} must depend on its author {author:?}",
                    phase.execution_id
                )));
            }
        }
        for dependency in &phase.depends_on {
            if let Some(&gate) = gates.get(dependency.as_str()) {
                if gate != phase.execution_id {
                    return Err(AppError::RunPlan(format!(
                        "phase {:?} must depend on review gate {gate:?} to use author {dependency:?}",
                        phase.execution_id
                    )));
                }
            }
        }
    }
    Ok(())
}

fn review_gates(plan: &RunPlan) -> Result<HashMap<&str, &str>, AppError> {
    let mut gates = HashMap::new();
    for phase in &plan.phases {
        let id = phase.execution_id.as_str();
        if !phase.phase_kind.is_code() && phase.handoff_topic.is_some() {
            return Err(AppError::RunPlan(format!(
                "phase {id:?} uses the artifact directory and cannot configure a handoff topic"
            )));
        }
        match (phase.phase_kind, &phase.review_phase_id) {
            (RunPhaseKind::ReviewGate, Some(author)) => {
                if !plan.phases.iter().any(|candidate| {
                    candidate.execution_id == *author && candidate.phase_kind.is_author()
                }) {
                    return Err(AppError::RunPlan(format!(
                        "review gate {id:?} must target a doc or content phase in this run"
                    )));
                }
                if gates.insert(author.as_str(), id).is_some() {
                    return Err(AppError::RunPlan(format!(
                        "author phase {author:?} must have exactly one review gate"
                    )));
                }
            }
            (RunPhaseKind::ReviewGate, None) => {
                return Err(AppError::RunPlan(format!(
                    "review gate {id:?} needs a doc or content phase to review"
                )));
            }
            (_, Some(_)) => {
                return Err(AppError::RunPlan(format!(
                    "only a review gate can select a phase to review ({id:?})"
                )));
            }
            (_, None) => {}
        }
    }
    for phase in &plan.phases {
        let id = phase.execution_id.as_str();
        if phase.phase_kind.is_author() && !gates.contains_key(id) {
            return Err(AppError::RunPlan(format!(
                "author phase {id:?} needs a review gate"
            )));
        }
    }
    Ok(gates)
}

pub(crate) fn phase_artifact_dir(
    root: &Path,
    plan: &RunPlan,
    index: usize,
) -> Result<PathBuf, AppError> {
    phase_artifact_dir_for(root, &plan.id, index, &plan.phases[index])
}

fn phase_artifact_dir_for(
    root: &Path,
    run_id: &str,
    index: usize,
    phase: &super::RunPhase,
) -> Result<PathBuf, AppError> {
    if phase.phase_kind.is_code() {
        return Err(AppError::RunPlan(
            "a code branch phase has no artifact directory".into(),
        ));
    }
    if run_id.is_empty()
        || !run_id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    {
        return Err(AppError::RunPlan(format!(
            "run id {run_id:?} cannot name an artifact directory"
        )));
    }

    let slug = phase
        .execution_id
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("-")
        .to_ascii_lowercase();
    let slug = slug.get(..64).unwrap_or(&slug).trim_end_matches('-');
    let folder = format!("p{}-{slug}", index + 1);
    Ok(root
        .join(".loopdeck")
        .join("artifacts")
        .join(run_id)
        .join(folder))
}

pub(crate) fn create_phase_artifact_dir(
    root: &Path,
    plan: &RunPlan,
    index: usize,
) -> Result<PathBuf, AppError> {
    let dir = phase_artifact_dir(root, plan, index)?;
    check_directories(root, &dir, true)?;
    Ok(dir)
}

pub(crate) fn artifact_dir_survives(
    root: &Path,
    run_id: &str,
    index: usize,
    phase: &super::RunPhase,
) -> bool {
    phase_artifact_dir_for(root, run_id, index, phase)
        .and_then(|dir| check_directories(root, &dir, false))
        .is_ok()
}

fn check_directories(root: &Path, dir: &Path, create: bool) -> Result<(), AppError> {
    let relative = dir.strip_prefix(root).map_err(|_| {
        AppError::InvalidPath(format!("{} lies outside the project", dir.display()))
    })?;
    let mut current = root.to_path_buf();
    for part in relative {
        current.push(part);
        match fs::symlink_metadata(&current) {
            Err(error) if create && error.kind() == ErrorKind::NotFound => {
                if let Err(error) = fs::create_dir(&current) {
                    if error.kind() != ErrorKind::AlreadyExists {
                        return Err(error.into());
                    }
                }
            }
            Err(error) => return Err(error.into()),
            Ok(_) => {}
        }
        if !fs::symlink_metadata(&current)?.is_dir() {
            return Err(AppError::InvalidPath(format!(
                "{} must be a physical directory",
                current.display()
            )));
        }
    }
    Ok(())
}

pub(crate) fn checked_artifact_path(
    root: &Path,
    plan: &RunPlan,
    index: usize,
) -> Result<PathBuf, AppError> {
    read_artifact(root, plan, index).map(|(path, _)| path)
}

pub(crate) fn read_artifact(
    root: &Path,
    plan: &RunPlan,
    index: usize,
) -> Result<(PathBuf, String), AppError> {
    if !plan.phases[index].phase_kind.is_author() {
        return Err(AppError::RunPlan(
            "only author phases write draft artifacts".into(),
        ));
    }
    let dir = phase_artifact_dir(root, plan, index)?;
    check_directories(root, &dir, false)?;
    let path = dir.join(ARTIFACT_FILE);
    ensure_regular_artifact(&path)?;
    let contents = fs::read_to_string(&path).map_err(|error| {
        AppError::RunPlan(format!(
            "cannot read artifact {} as UTF-8: {error}",
            path.display()
        ))
    })?;
    if contents.trim().is_empty() || contents.contains('\0') {
        return Err(AppError::RunPlan(format!(
            "artifact {} must contain Markdown text",
            path.display()
        )));
    }
    Ok((path, contents))
}

fn ensure_regular_artifact(path: &Path) -> Result<(), AppError> {
    let metadata = fs::symlink_metadata(path).map_err(|error| {
        AppError::RunPlan(format!("cannot read artifact {}: {error}", path.display()))
    })?;
    if !metadata.is_file() {
        return Err(AppError::InvalidPath(format!(
            "artifact {} must be a regular Markdown file",
            path.display()
        )));
    }
    Ok(())
}

fn approved_path(root: &Path, plan: &RunPlan, gate_index: usize) -> Result<PathBuf, AppError> {
    if plan.phases[gate_index].phase_kind != RunPhaseKind::ReviewGate {
        return Err(AppError::RunPlan(
            "only review gates publish approved artifacts".into(),
        ));
    }
    let dir = phase_artifact_dir(root, plan, gate_index)?;
    check_directories(root, &dir, false)?;
    Ok(dir.join(APPROVED_FILE))
}

pub(crate) fn publish_approved_artifact(
    root: &Path,
    plan: &RunPlan,
    gate_index: usize,
    contents: &str,
) -> Result<PathBuf, AppError> {
    let path = approved_path(root, plan, gate_index)?;
    let staged = path.with_extension(format!("{}.tmp", uuid::Uuid::new_v4()));
    crate::persist::atomic_write(&staged, contents)?;
    if let Err(error) = fs::rename(&staged, &path) {
        let _ = fs::remove_file(&staged);
        return Err(error.into());
    }
    Ok(path)
}

pub(crate) fn checked_approved_artifact_path(
    root: &Path,
    plan: &RunPlan,
    gate_index: usize,
) -> Result<PathBuf, AppError> {
    let path = approved_path(root, plan, gate_index)?;
    ensure_regular_artifact(&path)?;
    Ok(path)
}

pub(crate) fn parse_review(text: &str) -> Result<ReviewVerdict, AppError> {
    let mut lines = text.lines().filter(|line| !line.trim().is_empty()).rev();
    let rationale = lines
        .next()
        .and_then(|line| line.trim().strip_prefix(RATIONALE_MARKER))
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let outcome = lines
        .next()
        .and_then(|line| line.trim().strip_prefix(REVIEW_MARKER))
        .map(str::trim)
        .filter(|value| matches!(*value, "approve" | "revise" | "reject"));
    match (outcome, rationale) {
        (Some(outcome), Some(rationale)) => Ok(ReviewVerdict {
            outcome: outcome.to_owned(),
            rationale: rationale.to_owned(),
        }),
        _ => Err(AppError::RunPlan(
            "review must end with an approve, revise, or reject outcome and a non-empty rationale"
                .into(),
        )),
    }
}
