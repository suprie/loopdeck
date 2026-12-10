use super::{app_database_path, load_document, save_document, update_document};
use crate::error::AppError;
use crate::runplan::{self, RunPhase, RunPhaseStatus, RunPlan};
use std::{env, fs, path::Path, process::Command, sync::Barrier, thread};

const TEST_ROOT_ENV: &str = "LOOPDECK_STORE_CONTENTION_TEST_ROOT";

fn with_isolated_database(test_name: &str, exercise: impl FnOnce(&Path)) {
    // The operational pool is process-wide. Give each test process its own
    // database without changing the environment of other tests or workers.
    if let Some(root) = env::var_os(TEST_ROOT_ENV) {
        let root = Path::new(&root);
        let project = root.join("repo");
        fs::create_dir(&project).unwrap();
        let database = app_database_path(&project).unwrap();
        assert!(database.starts_with(root));
        assert!(!database.exists());
        exercise(&project);
        assert!(database.is_file());
        return;
    }

    let root = env::temp_dir().join(format!("loopdeck-store-{}", uuid::Uuid::new_v4()));
    fs::create_dir(&root).unwrap();
    let (_, module) = module_path!().split_once("::").unwrap();
    let result = Command::new(env::current_exe().unwrap())
        .args(["--exact", &format!("{module}::{test_name}"), "--nocapture"])
        .env(TEST_ROOT_ENV, &root)
        .env("TMPDIR", &root)
        .env("TMP", &root)
        .env("TEMP", &root)
        .output();
    fs::remove_dir_all(root).unwrap();

    let output = result.unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success() && stdout.contains("1 passed"),
        "{stdout}\n{stderr}"
    );
}

fn snapshot(kind: &str, generation: usize) -> String {
    format!(
        "{kind}\n{generation}\n{}",
        format!("{kind}-{generation}\n").repeat(128)
    )
}

#[test]
fn concurrent_readers_see_complete_snapshots() {
    with_isolated_database("concurrent_readers_see_complete_snapshots", |project| {
        const KINDS: [&str; 2] = ["run_queue_probe", "morning_report_probe"];
        const ROUNDS: usize = 8;

        for kind in KINDS {
            save_document(project, kind, &snapshot(kind, 0)).unwrap();
        }

        let legacy = project.join("absent.yaml");
        let start = Barrier::new(KINDS.len() * 2);
        for generation in 1..=ROUNDS {
            thread::scope(|scope| {
                for kind in KINDS {
                    let start = &start;
                    let legacy = &legacy;
                    scope.spawn(move || {
                        start.wait();
                        save_document(project, kind, &snapshot(kind, generation)).unwrap();
                    });
                    scope.spawn(move || {
                        start.wait();
                        let seen = load_document(project, kind, legacy).unwrap().unwrap();
                        assert!(
                            seen == snapshot(kind, generation - 1)
                                || seen == snapshot(kind, generation),
                            "read an invalid snapshot for {kind} in round {generation}"
                        );
                    });
                }
            });
        }

        for kind in KINDS {
            assert_eq!(
                load_document(project, kind, &legacy).unwrap().unwrap(),
                snapshot(kind, ROUNDS)
            );
        }
    });
}

#[test]
fn parallel_phase_updates_preserve_every_completion() {
    with_isolated_database(
        "parallel_phase_updates_preserve_every_completion",
        |project| {
            let initial = RunPlan {
                id: "parallel-run".into(),
                project: project.to_owned(),
                created: chrono::Utc::now(),
                consent: Default::default(),
                budgets: Default::default(),
                environment: Default::default(),
                wall_clock_secs: 0,
                stall_policy: Default::default(),
                max_concurrency: 4,
                phases: (0..4)
                    .map(|index| RunPhase {
                        execution_id: format!("parallel/phase-{index}"),
                        status: RunPhaseStatus::Running,
                        ..Default::default()
                    })
                    .collect(),
            };
            runplan::save(project, &initial).unwrap();

            let legacy = runplan::run_plan_path(project);
            let start = Barrier::new(initial.phases.len());
            thread::scope(|scope| {
                for index in 0..initial.phases.len() {
                    let start = &start;
                    let legacy = &legacy;
                    scope.spawn(move || {
                        start.wait();
                        update_document(project, "run_plan", legacy, move |prior| {
                            let prior =
                                prior.ok_or_else(|| AppError::RunPlan("missing plan".into()))?;
                            let mut plan: RunPlan = serde_yaml::from_str(prior)?;
                            let phase = &mut plan.phases[index];
                            assert_eq!(phase.status, RunPhaseStatus::Running);
                            phase.status = RunPhaseStatus::Completed;
                            phase.token_usage = 100 + index as u64;
                            plan.wall_clock_secs += 1;
                            Ok(serde_yaml::to_string(&plan)?)
                        })
                        .unwrap();
                    });
                }
            });

            let mut expected = initial;
            expected.wall_clock_secs = expected.phases.len() as u64;
            for (index, phase) in expected.phases.iter_mut().enumerate() {
                phase.status = RunPhaseStatus::Completed;
                phase.token_usage = 100 + index as u64;
            }
            assert_eq!(runplan::load(project).unwrap(), Some(expected));
            assert!(!legacy.exists());
        },
    );
}
