use crate::epic::{self, Epic};
use crate::error::AppError;
use crate::operational_store;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;

const DOCUMENT_KIND: &str = "board_state";
const PRD_STATUSES: [&str; 7] = [
    "proposed",
    "accepted",
    "backlog",
    "shortlisted",
    "in_progress",
    "needs_attention",
    "completed",
];

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct LoopMark {
    pub complete: bool,
    pub marked_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
struct PrdMark {
    status: String,
    authored_status: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct BoardState {
    #[serde(default)]
    loops: BTreeMap<String, LoopMark>,
    #[serde(default)]
    prds: BTreeMap<String, PrdMark>,
}

impl BoardState {
    pub fn loop_mark(&self, id: &str) -> Option<&LoopMark> {
        self.loops.get(id)
    }

    pub fn mark_loop(&mut self, id: &str, complete: bool, marked_at: DateTime<Utc>) {
        self.loops.insert(
            id.to_string(),
            LoopMark {
                complete,
                marked_at,
            },
        );
    }

    fn mark_prd(&mut self, key: &str, status: &str, authored_status: &str) {
        if status == authored_status {
            self.prds.remove(key);
        } else {
            self.prds.insert(
                key.to_string(),
                PrdMark {
                    status: status.to_string(),
                    authored_status: authored_status.to_string(),
                },
            );
        }
    }

    pub fn apply(&self, epics: &mut [Epic]) {
        for epic in epics {
            for prd in &mut epic.prds {
                if let Some(mark) = self
                    .prds
                    .get(&format!("{}/{}", epic.slug, prd.slug))
                    .filter(|mark| mark.authored_status == prd.status)
                {
                    prd.status = mark.status.clone();
                }
                for item in prd.phases.iter_mut().flat_map(|phase| &mut phase.loops) {
                    if let Some(mark) = item.id.as_deref().and_then(|id| self.loop_mark(id)) {
                        item.checked = mark.complete;
                    }
                }
            }
        }
    }
}

fn parse(payload: Option<&str>) -> Result<BoardState, AppError> {
    Ok(payload
        .map(serde_yaml::from_str)
        .transpose()?
        .unwrap_or_default())
}

pub async fn load_async(root: &Path) -> Result<BoardState, AppError> {
    parse(
        operational_store::load_current_document_async(root, DOCUMENT_KIND)
            .await?
            .as_deref(),
    )
}

async fn update(
    root: &Path,
    change: impl FnOnce(&mut BoardState) + Send + 'static,
) -> Result<(), AppError> {
    operational_store::update_current_document_async(root, DOCUMENT_KIND, move |payload| {
        let mut state = parse(payload)?;
        change(&mut state);
        Ok(serde_yaml::to_string(&state)?)
    })
    .await
}

pub async fn set_loop_complete(root: &Path, id: &str, complete: bool) -> Result<(), AppError> {
    epic::unique_loop_location(root, id)?;
    let id = id.to_string();
    update(root, move |state| {
        state.mark_loop(&id, complete, Utc::now())
    })
    .await
}

pub async fn set_prd_status(
    root: &Path,
    epic_slug: &str,
    prd_filename: &str,
    status: &str,
) -> Result<(), AppError> {
    if !PRD_STATUSES.contains(&status) {
        return Err(AppError::Config(format!("invalid PRD status: {status}")));
    }
    let prd = epic::parse_epics(root)
        .into_iter()
        .filter(|epic| epic.slug == epic_slug)
        .flat_map(|epic| epic.prds)
        .find(|prd| prd.file == prd_filename)
        .ok_or_else(|| {
            AppError::ProjectNotFound(format!("PRD file not found: {epic_slug}/{prd_filename}"))
        })?;
    let key = format!("{epic_slug}/{}", prd.slug);
    let status = status.to_string();
    update(root, move |state| {
        state.mark_prd(&key, &status, &prd.status)
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    const PRD: &str = "---\nprd: prd-x\nepic: e\nstatus: proposed\ndescription: d\n---\n\n## Phases\n\n### Phase 1\n\n- [ ] `x/one` One\n";

    fn project() -> (std::path::PathBuf, std::path::PathBuf) {
        let root = std::env::temp_dir().join(format!("loopdeck-board-{}", uuid::Uuid::new_v4()));
        let epic = root.join("docs/epics/e");
        std::fs::create_dir_all(&epic).unwrap();
        std::fs::write(
            epic.join("README.md"),
            "---\ntitle: E\nslug: e\nmilestone: \"1.0.0\"\nstatus: proposed\ndescription: d\n---\n",
        )
        .unwrap();
        let prd = epic.join("prd-x.md");
        std::fs::write(&prd, PRD).unwrap();
        (root, prd)
    }

    async fn board(root: &Path) -> Epic {
        let mut epics = epic::parse_epics(root);
        load_async(root).await.unwrap().apply(&mut epics);
        epics.remove(0)
    }

    #[tokio::test]
    async fn board_edits_persist_without_touching_the_prd() {
        let (root, prd) = project();
        set_loop_complete(&root, "x/one", true).await.unwrap();
        set_prd_status(&root, "e", "prd-x.md", "in_progress")
            .await
            .unwrap();
        let shown = board(&root).await;
        assert_eq!(shown.prds[0].status, "in_progress");
        assert!(shown.prds[0].phases[0].loops[0].checked);
        assert_eq!(std::fs::read_to_string(&prd).unwrap(), PRD);

        set_loop_complete(&root, "x/one", false).await.unwrap();
        assert!(!board(&root).await.prds[0].phases[0].loops[0].checked);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn a_later_authored_status_replaces_the_local_one() {
        let (root, prd) = project();
        set_prd_status(&root, "e", "prd-x.md", "shortlisted")
            .await
            .unwrap();
        std::fs::write(&prd, PRD.replace("status: proposed", "status: accepted")).unwrap();
        assert_eq!(board(&root).await.prds[0].status, "accepted");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn rejects_unknown_statuses_prds_and_loops() {
        let (root, _) = project();
        assert!(set_prd_status(&root, "e", "prd-x.md", "shipped")
            .await
            .is_err());
        assert!(set_prd_status(&root, "e", "missing.md", "backlog")
            .await
            .is_err());
        assert!(set_loop_complete(&root, "x/missing", true).await.is_err());
        std::fs::remove_dir_all(root).unwrap();
    }
}
