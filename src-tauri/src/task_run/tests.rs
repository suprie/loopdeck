use super::board::TaskEdit;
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
        let root = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(format!("loopdeck-task-test-{}", Uuid::new_v4()));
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
            placement: Placement::default(),
            checklist: Vec::new(),
            base: git::head_commit(&checkout),
            check,
            worktree: repo.0.join("task").join("worktree"),
            branch: "loopdeck/test-task".into(),
            attempts: vec![Attempt::new("Preparing worktree")],
        };
        git::worktree_add_from(
            &checkout,
            &task.worktree,
            &task.branch,
            task.base().unwrap(),
        )
        .unwrap();
        let saved = task.clone();
        update(&checkout, move |store| {
            store.tasks.push(saved);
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

#[tokio::test]
async fn card_edits_survive_a_running_worker_and_its_result() {
    let (repo, mut task, live) = Repo::new(None).await;
    let root = repo.checkout();
    board::edit(
        &root,
        task.id.clone(),
        TaskEdit::AddCheck {
            title: "Say hello".into(),
        },
    )
    .await
    .unwrap();
    board::edit(
        &root,
        task.id.clone(),
        TaskEdit::SetCheck {
            index: 0,
            title: "Say hello".into(),
            checked: true,
        },
    )
    .await
    .unwrap();
    assert!(board::edit(
        &root,
        task.id.clone(),
        TaskEdit::Move {
            placement: Placement::Done
        }
    )
    .await
    .is_err());
    std::fs::write(task.worktree.join("greeting.txt"), "Hello\n").unwrap();
    verify(&root, &mut task, &live).await.unwrap();
    save(&root, &task).await.unwrap();

    let saved = get(&root, &task.id).await.unwrap();
    assert_eq!(saved.last().status, Status::Ready);
    assert_eq!(saved.attempts.len(), 1);
    assert!(saved.checklist[0].checked);
    let request = board::agent_request(&root, &task.id).await.unwrap();
    assert!(request.ends_with("Checklist:\n- [x] Say hello"));

    let moved = |placement| board::edit(&root, task.id.clone(), TaskEdit::Move { placement });
    assert!(moved(Placement::Shortlist).await.is_err());
    moved(Placement::Done).await.unwrap();
    assert_eq!(
        get(&root, &task.id).await.unwrap().placement,
        Placement::Done
    );
    assert!(board::delete(&root, task.id.clone()).await.is_err());
}

#[tokio::test]
async fn a_saved_idea_starts_from_the_latest_commit() {
    let (repo, started, _) = Repo::new(None).await;
    let root = repo.checkout();
    let idea = LocalTask::saved(
        Uuid::new_v4().to_string(),
        "Fix the typo".into(),
        None,
        &repo.0.join("idea"),
    );
    let id = idea.id.clone();
    let old_head = started.base().unwrap().to_owned();
    update(&root, move |store| {
        store.tasks.push(idea);
        Ok(())
    })
    .await
    .unwrap();
    assert!(!repo.0.join("idea").exists());
    let moved = |placement| board::edit(&root, id.clone(), TaskEdit::Move { placement });
    moved(Placement::Shortlist).await.unwrap();
    board::edit(
        &root,
        id.clone(),
        TaskEdit::SetPrompt {
            prompt: " Fix the README typo ".into(),
        },
    )
    .await
    .unwrap();
    git::checked(
        &root,
        &[
            "-c",
            "commit.gpgsign=false",
            "commit",
            "--allow-empty",
            "-m",
            "Later",
        ],
    )
    .unwrap();

    let (task, guard) = prepare_start(&root, &id).await.unwrap();
    assert_eq!(task.prompt, "Fix the README typo");
    assert_eq!(task.base, git::head_commit(&root));
    assert_ne!(task.base().unwrap(), old_head);
    assert_eq!(task.placement, Placement::Backlog);
    assert_eq!(task.last().status, Status::Running);
    assert!(prepare_start(&root, &id).await.is_err());
    drop(guard);
    assert!(prepare_start(&root, &id).await.is_err());
    assert!(board::edit(
        &root,
        id.clone(),
        TaskEdit::SetPrompt {
            prompt: "Something else".into()
        }
    )
    .await
    .is_err());
}

#[tokio::test]
async fn board_tasks_import_once_alongside_tasks_from_the_previous_version() {
    let (repo, started, _) = Repo::new(None).await;
    let root = repo.checkout();
    let mut legacy = serde_json::to_value([&started]).unwrap();
    for field in ["placement", "checklist"] {
        legacy[0].as_object_mut().unwrap().remove(field);
    }
    operational_store::update_current_document_async(&root, DOCUMENT, move |_| {
        Ok(legacy.to_string())
    })
    .await
    .unwrap();
    import_board_tasks(&root).await.unwrap();
    assert!(read(&root).await.unwrap().imported_board_tasks.is_none());

    let first = Uuid::new_v4();
    let second = Uuid::new_v4();
    let content = format!(
        "# Tasks\n\n## First\n- **ID**: {first}\n- **Status**: backlog\n\n## Second\n- **ID**: {second}\n- **Status**: done\n"
    );
    let file = root.join("docs/tasks.md");
    std::fs::create_dir_all(root.join("docs")).unwrap();
    std::fs::write(&file, format!("{content}```\n")).unwrap();
    assert!(import_board_tasks(&root).await.is_err());
    assert_eq!(read(&root).await.unwrap().tasks.len(), 1);

    std::fs::write(&file, &content).unwrap();
    let (one, two) = tokio::join!(import_board_tasks(&root), import_board_tasks(&root));
    one.unwrap();
    two.unwrap();
    let ids = |store: TaskStore| {
        store
            .tasks
            .into_iter()
            .rev()
            .map(|task| task.id)
            .collect::<Vec<_>>()
    };
    let store = read(&root).await.unwrap();
    assert_eq!(store.imported_board_tasks, Some(2));
    assert_eq!(
        ids(store),
        [started.id.clone(), first.to_string(), second.to_string()]
    );
    assert_eq!(std::fs::read_to_string(&file).unwrap(), content);

    board::delete(&root, first.to_string()).await.unwrap();
    import_board_tasks(&root).await.unwrap();
    assert_eq!(
        ids(read(&root).await.unwrap()),
        [started.id, second.to_string()]
    );
}
