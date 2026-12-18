use super::*;
use std::os::unix::fs::PermissionsExt;

struct Repo(PathBuf);

impl Drop for Repo {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

impl Repo {
    async fn new(check: Option<Vec<String>>) -> (Self, LocalTask, LiveAttempt) {
        let root = std::env::temp_dir().join(format!("loopdeck-task-test-{}", Uuid::new_v4()));
        let repo = Self(root);
        let checkout = repo.0.join("repo");
        std::fs::create_dir_all(&checkout).unwrap();
        git::checked(&checkout, &["init"]).unwrap();
        git::checked(&checkout, &["config", "user.name", "LoopDeck test"]).unwrap();
        git::checked(
            &checkout,
            &["config", "user.email", "loopdeck@example.invalid"],
        )
        .unwrap();
        std::fs::write(checkout.join("README.md"), "Base\n").unwrap();
        git::checked(&checkout, &["add", "README.md"]).unwrap();
        git::checked(
            &checkout,
            &["-c", "commit.gpgsign=false", "commit", "-m", "Initial"],
        )
        .unwrap();
        let task = LocalTask {
            id: Uuid::new_v4().to_string(),
            prompt: "Create greeting.txt containing exactly Hello".into(),
            base: git::head_commit(&checkout).unwrap(),
            check,
            worktree: repo.0.join("task").join("worktree"),
            branch: "loopdeck/test-task".into(),
            attempts: vec![Attempt::new("Preparing worktree")],
        };
        git::worktree_add_from(&checkout, &task.worktree, &task.branch, &task.base).unwrap();
        let saved = task.clone();
        update(&checkout, move |tasks| {
            tasks.push(saved);
            Ok(())
        })
        .await
        .unwrap();
        let live = LiveAttempt {
            stop: Mutex::new(None),
            activity: Arc::new(Mutex::new(task.last().activity.clone())),
            question: QuestionSlot::default(),
        };
        (repo, task, live)
    }

    fn checkout(&self) -> PathBuf {
        self.0.join("repo")
    }

    fn fixture(&self, turn_end: &str) -> PathBuf {
        let path = self.0.join("codex-fixture");
        let script = format!(
            r#"#!/bin/sh
while IFS= read -r request; do
  case "$request" in
    *'"method":"initialize"'*) printf '%s\n' '{{"id":1,"result":{{}}}}' ;;
    *'"method":"initialized"'*) ;;
    *'"method":"collaborationMode/list"'*) printf '%s\n' '{{"id":2,"result":{{"data":[]}}}}' ;;
    *'"method":"model/list"'*) printf '%s\n' '{{"id":3,"result":{{"data":[]}}}}' ;;
    *'"method":"thread/start"'*) printf '%s\n' '{{"id":4,"result":{{"thread":{{"id":"fixture"}}}}}}' ;;
    *'"method":"turn/start"'*)
      printf '%s\n' '{{"id":5,"result":{{"turn":{{"id":"turn-1"}}}}}}'
      printf '%s\n' Hello > greeting.txt
      {turn_end}
      ;;
    *) exit 19 ;;
  esac
done
"#
        );
        std::fs::write(&path, script).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    }
}

#[tokio::test]
async fn a_diff_is_ready_without_a_model_verdict_and_includes_new_files() {
    let (repo, mut task, live) = Repo::new(Some(vec![
        "/usr/bin/grep".into(),
        "-qx".into(),
        "Hello".into(),
        "greeting.txt".into(),
    ]))
    .await;
    let fixture = repo.fixture(r#"printf '%s\n' '{"method":"turn/completed","params":{"threadId":"fixture","turn":{"id":"turn-1","status":"completed"}}}'"#);
    let root = repo.checkout();
    tokio::time::timeout(
        Duration::from_secs(10),
        run_codex_with_binary(&root, &mut task, &live, &fixture),
    )
    .await
    .unwrap()
    .unwrap();
    verify(&root, &mut task, &live).await.unwrap();
    assert_eq!(task.last().status, Status::Ready);
    let tree = task.last().tree.as_ref().unwrap();
    assert_eq!(
        git::checked(&root, &["show", &format!("{tree}:greeting.txt")])
            .unwrap()
            .trim(),
        "Hello"
    );
    assert_eq!(
        git::checked(&task.worktree, &["status", "--short"])
            .unwrap()
            .trim(),
        "?? greeting.txt"
    );
    assert!(!root.join("greeting.txt").exists());
}

#[tokio::test]
async fn provider_exit_preserves_work_and_saves_a_cause() {
    let (repo, mut task, live) = Repo::new(None).await;
    let fixture = repo.fixture("exit 23");
    let root = repo.checkout();
    let result = tokio::time::timeout(
        Duration::from_secs(10),
        run_codex_with_binary(&root, &mut task, &live, &fixture),
    )
    .await
    .unwrap();
    assert!(result.is_err());
    finish(&mut task, &live, result);
    save(&root, &task).await.unwrap();
    let saved = get(&root, &task.id).await.unwrap();
    assert_eq!(saved.last().status, Status::Stopped);
    assert!(saved
        .last()
        .reason
        .as_deref()
        .unwrap()
        .contains("Codex app-server"));
    assert!(saved.worktree.join("greeting.txt").exists());
}

#[tokio::test]
async fn reconcile_respects_the_worker_lock_and_records_an_abandoned_attempt() {
    let (repo, mut task, _) = Repo::new(None).await;
    let root = repo.checkout();
    let guard = lease(task.directory()).unwrap().unwrap();
    reconcile(&root, &mut task).await.unwrap();
    assert_eq!(task.last().status, Status::Running);
    let progress = vec![activity("Codex used apply_patch")];
    crate::persist::atomic_write(
        &task.activity_path(),
        &serde_json::to_string(&progress).unwrap(),
    )
    .unwrap();
    let _inherited_by_child = guard.0.try_clone().unwrap();
    drop(guard);
    reconcile(&root, &mut task).await.unwrap();
    assert_eq!(
        get(&root, &task.id).await.unwrap().last().status,
        Status::Stopped
    );
    assert!(task.last().reason.as_deref().unwrap().contains("closed"));
    assert_eq!(task.last().activity[0].message, "Codex used apply_patch");
}

#[tokio::test]
async fn empty_work_and_failed_or_mutating_checks_do_not_pass() {
    let (repo, mut task, live) = Repo::new(Some(vec!["/usr/bin/false".into()])).await;
    let root = repo.checkout();
    verify(&root, &mut task, &live).await.unwrap();
    assert_eq!(task.last().status, Status::NoChanges);
    assert!(task.last().tree.is_none());

    std::fs::write(task.worktree.join("greeting.txt"), "Hello\n").unwrap();
    task.attempts.push(Attempt::new("Checking"));
    verify(&root, &mut task, &live).await.unwrap();
    assert_eq!(task.last().status, Status::ChecksNeedAttention);
    assert!(task.last().reason.as_deref().unwrap().contains("exited"));

    task.attempts.push(Attempt::new("Checking"));
    task.check = Some(vec![
        "/bin/sh".into(),
        "-c".into(),
        "printf 'Changed\\n' > greeting.txt".into(),
    ]);
    verify(&root, &mut task, &live).await.unwrap();
    assert_eq!(task.last().status, Status::ChecksNeedAttention);
    assert!(task.last().reason.as_deref().unwrap().contains("changed"));
    let tree = task.last().tree.as_ref().unwrap();
    assert_eq!(
        git::checked(&root, &["show", &format!("{tree}:greeting.txt")])
            .unwrap()
            .trim(),
        "Changed"
    );
}

#[tokio::test]
#[ignore = "uses the installed Codex CLI and its provider credentials"]
async fn live_codex_task_reaches_one_local_review() {
    let (repo, mut task, live) = Repo::new(Some(vec![
        "/usr/bin/grep".into(),
        "-qx".into(),
        "Hello".into(),
        "greeting.txt".into(),
    ]))
    .await;
    let root = repo.checkout();
    tokio::time::timeout(
        Duration::from_secs(90),
        drive(&root, &mut task, &live, false),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(task.last().status, Status::Ready);
}
