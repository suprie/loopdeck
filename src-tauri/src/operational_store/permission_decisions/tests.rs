use super::*;
use crate::operational_store::tests::temp_dir;
use serde_json::json;

fn bash<'a>(input: &'a Value, state: &'a DecisionState, automatic: bool) -> PermissionDecision<'a> {
    PermissionDecision {
        request_id: "0",
        provider: Provider::Codex,
        tool_name: "Bash",
        input,
        state,
        reason: "",
        automatic,
    }
}

#[tokio::test]
async fn overlapping_runs_only_report_their_own_decisions() {
    let first = temp_dir("audit-first");
    let second = temp_dir("audit-second");
    let input = json!({ "command": "cargo test" });
    let allowed = DecisionState::Allowed;
    let denied = DecisionState::Denied;
    let run_one = PermissionRecorder::new(&first, "run-1", "spec/a", 1);
    let retry = PermissionRecorder::new(&first, "run-1", "spec/a", 2);
    let run_two = PermissionRecorder::new(&first, "run-2", "spec/a", 1);
    let other_project = PermissionRecorder::new(&second, "run-1", "spec/a", 1);

    run_one.record(bash(&input, &allowed, true)).unwrap();
    run_two.record(bash(&input, &denied, true)).unwrap();
    other_project.record(bash(&input, &denied, true)).unwrap();
    retry.record(bash(&input, &allowed, true)).unwrap();
    run_two.record(bash(&input, &allowed, true)).unwrap();

    let one = audit_for_run(&first, "run-1").await.unwrap();
    assert_eq!((one.decision_count, one.auto_allow_count), (2, 2));
    assert!(one.floor_denials.is_empty());
    let two = audit_for_run(&first, "run-2").await.unwrap();
    assert_eq!((two.decision_count, two.auto_allow_count), (2, 1));
    assert_eq!(two.floor_denials, ["Bash: cargo test"]);
    let other = audit_for_run(&second, "run-1").await.unwrap();
    assert_eq!((other.decision_count, other.auto_allow_count), (1, 0));
    assert_eq!(other.floor_denials.len(), 1);
    let missing = audit_for_run(&second, "run-2").await.unwrap();
    assert_eq!(missing.decision_count, 0);
}

#[tokio::test]
async fn user_answers_are_recorded_but_are_not_policy_decisions() {
    let project = temp_dir("audit-user");
    let recorder = PermissionRecorder::new(&project, "run", "spec/a", 1);
    let input = json!({ "command": "cargo test" });
    for state in [DecisionState::Allowed, DecisionState::Denied] {
        recorder.record(bash(&input, &state, false)).unwrap();
    }

    let audit = audit_for_run(&project, "run").await.unwrap();
    assert_eq!((audit.decision_count, audit.auto_allow_count), (2, 0));
    assert!(audit.floor_denials.is_empty());
}

#[tokio::test]
async fn denied_input_is_redacted_and_shortened_without_losing_the_reason() {
    let project = temp_dir("audit-redact");
    let recorder = PermissionRecorder::new(&project, "run", "spec/a", 1);
    let secret = format!("ghp_{}", "a1B2".repeat(9));
    let input = json!({ "command": format!("sudo echo {secret} {}", "é".repeat(400)) });
    let mut decision = bash(&input, &DecisionState::Denied, true);
    decision.reason = "blocked by policy floor";
    recorder.record(decision).unwrap();

    let denial = audit_for_run(&project, "run")
        .await
        .unwrap()
        .floor_denials
        .remove(0);
    assert!(denial.starts_with("Bash: sudo echo "));
    assert!(!denial.contains(&secret));
    assert!(denial.ends_with("é… — blocked by policy floor"));
}
