use crate::operational_store;
use serde::Serialize;
use std::path::Path;
use std::sync::OnceLock;
use tauri::{AppHandle, Emitter};

static DESKTOP_APP: OnceLock<AppHandle> = OnceLock::new();

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ChangeKind {
    RunPlan,
    Delivery,
    Report,
    Activity,
}

#[derive(Clone, Serialize)]
struct RunStatusChanged {
    project_path: String,
    kind: ChangeKind,
}

pub(crate) fn install(app: AppHandle) {
    let _ = DESKTOP_APP.set(app);
}

pub(crate) fn notify(root: &Path, kind: ChangeKind) {
    // Persistence is also used by the standalone state CLI.
    let Some(app) = DESKTOP_APP.get() else {
        return;
    };

    let payload = RunStatusChanged {
        project_path: operational_store::project_root(root)
            .to_string_lossy()
            .into_owned(),
        kind,
    };
    if let Err(error) = app.emit("run-status-changed", payload) {
        tracing::warn!("failed to emit run status change: {error}");
    }
}

#[cfg(test)]
mod tests {
    use super::{ChangeKind, RunStatusChanged};
    use serde_json::json;

    #[test]
    fn serializes_only_project_path_and_change_kind() {
        for (kind, label) in [
            (ChangeKind::RunPlan, "run_plan"),
            (ChangeKind::Delivery, "delivery"),
            (ChangeKind::Report, "report"),
            (ChangeKind::Activity, "activity"),
        ] {
            let payload = RunStatusChanged {
                project_path: "/projects/main".into(),
                kind,
            };
            assert_eq!(
                serde_json::to_value(payload).unwrap(),
                json!({ "project_path": "/projects/main", "kind": label })
            );
        }
    }
}
