use super::fixtures::{create_temp_repo, write_epic, write_prd, VALID_EPIC_README, VALID_PRD};
use crate::epic::{
    complete_prd_loop, migrate_prd_order, parse_epics, parse_prd, promote_epic_loop,
    read_spec_file, set_prd_order, toggle_prd_loop, write_spec_file,
};
use crate::error::AppError;
use std::path::Path;

fn write_loops_md(dir: &Path, body: &str) {
    std::fs::create_dir_all(dir.join(".loopdeck")).unwrap();
    std::fs::write(dir.join(".loopdeck").join("loops.md"), body).unwrap();
}

#[test]
fn complete_prd_loop_accepts_the_slug_without_md() {
    let dir = create_temp_repo();
    write_epic(&dir, "support-project-management", VALID_EPIC_README);
    write_prd(
        &dir,
        "support-project-management",
        "prd-spec-layer.md",
        VALID_PRD,
    );

    // `find_loop_by_id` addresses the PRD by frontmatter slug (no `.md`);
    // delivery automation passes that form straight through.
    complete_prd_loop(
        &dir,
        "support-project-management",
        "prd-spec-layer",
        "Write unit tests",
    )
    .unwrap();

    let updated = std::fs::read_to_string(
        dir.join("docs")
            .join("epics")
            .join("support-project-management")
            .join("prd-spec-layer.md"),
    )
    .unwrap();
    assert!(updated.contains("- [x] Write unit tests"));
    assert!(updated.contains("- [ ] Register Tauri commands"));

    // Idempotent: a second call never reopens or errors.
    complete_prd_loop(
        &dir,
        "support-project-management",
        "prd-spec-layer.md",
        "Write unit tests",
    )
    .unwrap();
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn test_migrate_prd_order_backfills_missing_and_is_idempotent() {
    let dir = create_temp_repo();
    // README order: prd-b before prd-a (opposite of filename order), so
    // the backfilled values must follow the README, not the alphabet.
    let readme = format!(
        "{VALID_EPIC_README}\n## PRD Index\n\n\
             | PRD | Covers |\n|-----|--------|\n\
             | [prd-b.md](./prd-b.md) | B |\n\
             | [prd-a.md](./prd-a.md) | A |\n"
    );
    write_epic(&dir, "support-project-management", &readme);
    write_prd(
        &dir,
        "support-project-management",
        "prd-a.md",
        &VALID_PRD.replace("prd-spec-layer", "prd-a"),
    );
    write_prd(
        &dir,
        "support-project-management",
        "prd-b.md",
        &VALID_PRD.replace("prd-spec-layer", "prd-b"),
    );

    let updated = migrate_prd_order(&dir, "support-project-management").unwrap();
    assert_eq!(updated, 2);

    let epics = parse_epics(&dir);
    let epic = &epics[0];
    assert_eq!(epic.prds[0].file, "prd-b.md");
    assert_eq!(epic.prds[0].order, Some(10));
    assert_eq!(epic.prds[1].file, "prd-a.md");
    assert_eq!(epic.prds[1].order, Some(20));

    // Idempotent: nothing left to backfill on a second run.
    let updated_again = migrate_prd_order(&dir, "support-project-management").unwrap();
    assert_eq!(updated_again, 0);

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn test_set_prd_order_overwrites_existing_and_reorders() {
    let dir = create_temp_repo();
    write_epic(&dir, "support-project-management", VALID_EPIC_README);
    write_prd(
        &dir,
        "support-project-management",
        "prd-a.md",
        &VALID_PRD.replace("prd-spec-layer", "prd-a"),
    );
    write_prd(
        &dir,
        "support-project-management",
        "prd-b.md",
        &VALID_PRD.replace("prd-spec-layer", "prd-b"),
    );

    // Backfill first so both PRDs already carry an `order:` value...
    migrate_prd_order(&dir, "support-project-management").unwrap();
    let before = parse_epics(&dir);
    assert_eq!(before[0].prds[0].file, "prd-a.md"); // alphabetical fallback

    // ...then explicitly reorder b before a — must overwrite, not skip.
    set_prd_order(
        &dir,
        "support-project-management",
        &["prd-b.md".to_string(), "prd-a.md".to_string()],
    )
    .unwrap();

    let after = parse_epics(&dir);
    let epic = &after[0];
    assert_eq!(epic.prds[0].file, "prd-b.md");
    assert_eq!(epic.prds[0].order, Some(10));
    assert_eq!(epic.prds[1].file, "prd-a.md");
    assert_eq!(epic.prds[1].order, Some(20));

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn test_set_prd_order_rejects_non_matching_file_set() {
    let dir = create_temp_repo();
    write_epic(&dir, "support-project-management", VALID_EPIC_README);
    write_prd(
        &dir,
        "support-project-management",
        "prd-a.md",
        &VALID_PRD.replace("prd-spec-layer", "prd-a"),
    );
    write_prd(
        &dir,
        "support-project-management",
        "prd-b.md",
        &VALID_PRD.replace("prd-spec-layer", "prd-b"),
    );

    // Missing "prd-b.md" — not a permutation of the epic's actual PRDs.
    let err = set_prd_order(
        &dir,
        "support-project-management",
        &["prd-a.md".to_string()],
    );
    assert!(matches!(err, Err(AppError::Config(_))));

    // A traversal attempt fails the same way — never matches a real filename.
    let err = set_prd_order(
        &dir,
        "support-project-management",
        &["../../etc/passwd".to_string(), "prd-a.md".to_string()],
    );
    assert!(matches!(err, Err(AppError::Config(_))));

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn test_promote_into_empty_current_succeeds() {
    let dir = create_temp_repo();
    write_loops_md(
            &dir,
            "# Loops\n\n## Current\n\n_No active loop._\n\n## Next Steps\n- [ ] Keep this\n\n## History\n\n### 2026-06-01 — Old\n- **Status**: completed\n",
        );

    promote_epic_loop(&dir, "my-epic", "prd-spec-layer.md", "Define structs").unwrap();

    let written = std::fs::read_to_string(dir.join(".loopdeck").join("loops.md")).unwrap();
    // Back-reference bullets present.
    assert!(written.contains("- **Epic**: my-epic"));
    assert!(written.contains("- **PRD**: prd-spec-layer"));
    assert!(written.contains("- **Goal**: Define structs"));
    assert!(written.contains("- **Status**: in_progress"));
    // PRD ref is the filename without .md.
    assert!(!written.contains("prd-spec-layer.md"));
    // Rest of the file preserved.
    assert!(written.contains("## Next Steps"), "Next Steps preserved");
    assert!(
        written.contains("- [ ] Keep this"),
        "Next Steps content preserved"
    );
    assert!(written.contains("## History"), "History preserved");
    assert!(
        written.contains("### 2026-06-01 — Old"),
        "History entry preserved"
    );
    // The old "No active loop" sentinel is gone.
    assert!(!written.contains("_No active loop._"));

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn test_promote_refuses_when_current_occupied() {
    let dir = create_temp_repo();
    write_loops_md(
            &dir,
            "# Loops\n\n## Current\n- **Started**: 2026-07-01\n- **Goal**: Existing work\n- **Status**: in_progress\n\n## Next Steps\n\n## History\n",
        );

    let err = promote_epic_loop(&dir, "epic", "prd.md", "New loop").unwrap_err();
    match err {
        AppError::Conflict(msg) => assert!(msg.contains("already in progress")),
        other => panic!("expected Conflict, got {other:?}"),
    }

    // File untouched.
    let written = std::fs::read_to_string(dir.join(".loopdeck").join("loops.md")).unwrap();
    assert!(written.contains("Existing work"));
    assert!(!written.contains("New loop"));

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn test_promote_creates_loops_md_when_absent() {
    let dir = create_temp_repo();
    // No .loopdeck/loops.md at all.
    promote_epic_loop(&dir, "epic", "prd.md", "First loop").unwrap();

    let written = std::fs::read_to_string(dir.join(".loopdeck").join("loops.md")).unwrap();
    assert!(written.contains("- **Goal**: First loop"));
    assert!(written.contains("- **Epic**: epic"));
    assert!(written.contains("- **PRD**: prd"));

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn test_promote_prd_ref_strips_md_suffix() {
    let dir = create_temp_repo();
    write_loops_md(
        &dir,
        "# Loops\n\n## Current\n\n_No active loop._\n\n## History\n",
    );

    promote_epic_loop(&dir, "e", "prd-epics-view.md", "Build UI").unwrap();

    let written = std::fs::read_to_string(dir.join(".loopdeck").join("loops.md")).unwrap();
    assert!(written.contains("- **PRD**: prd-epics-view\n"));
    assert!(!written.contains("prd-epics-view.md"));

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn test_toggle_prd_loop_unchecked_to_checked() {
    let dir = create_temp_repo();
    write_epic(
        &dir,
        "e",
        &VALID_EPIC_README.replace("support-project-management", "e"),
    );
    write_prd(
        &dir,
        "e",
        "prd-x.md",
        &VALID_PRD.replace("prd-spec-layer", "prd-x"),
    );

    let now_checked =
        toggle_prd_loop(&dir, "e", "prd-x.md", "Define Epic and Prd structs").unwrap();
    assert!(now_checked);

    let written =
        std::fs::read_to_string(dir.join("docs").join("epics").join("e").join("prd-x.md")).unwrap();
    assert!(written.contains("- [x] Define Epic and Prd structs"));
    // Other items untouched.
    assert!(written.contains("- [ ] Write unit tests"));

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn test_toggle_prd_loop_checked_to_unchecked() {
    let dir = create_temp_repo();
    write_epic(
        &dir,
        "e",
        &VALID_EPIC_README.replace("support-project-management", "e"),
    );
    write_prd(
        &dir,
        "e",
        "prd-x.md",
        &VALID_PRD.replace("prd-spec-layer", "prd-x"),
    );

    // "Implement frontmatter extractor" starts as `- [x]` in VALID_PRD.
    let now_checked =
        toggle_prd_loop(&dir, "e", "prd-x.md", "Implement frontmatter extractor").unwrap();
    assert!(!now_checked);

    let written =
        std::fs::read_to_string(dir.join("docs").join("epics").join("e").join("prd-x.md")).unwrap();
    assert!(written.contains("- [ ] Implement frontmatter extractor"));

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn test_toggle_prd_loop_missing_file_errors() {
    let dir = create_temp_repo();
    let err = toggle_prd_loop(&dir, "nope", "missing.md", "anything");
    assert!(err.is_err());
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn test_toggle_prd_loop_item_not_found_errors() {
    let dir = create_temp_repo();
    write_epic(
        &dir,
        "e",
        &VALID_EPIC_README.replace("support-project-management", "e"),
    );
    write_prd(
        &dir,
        "e",
        "prd-x.md",
        &VALID_PRD.replace("prd-spec-layer", "prd-x"),
    );

    let err = toggle_prd_loop(&dir, "e", "prd-x.md", "nonexistent loop");
    assert!(err.is_err());

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn test_toggle_prd_loop_rejects_traversal_in_slug() {
    // PRD FR3: `epic_slug` is joined into a filesystem path, so a `../`
    // in it must not escape `docs/epics/` and touch a file outside the
    // sandbox. Seed a real file outside docs/epics/ to prove the toggle
    // does NOT reach it.
    let dir = create_temp_repo();
    std::fs::write(dir.join("secret.md"), "- [ ] pwned\n").unwrap();

    let err = toggle_prd_loop(&dir, "../../.", "secret.md", "pwned");
    assert!(
        err.is_err(),
        "traversal in epic_slug must be rejected, not followed"
    );
    // The out-of-sandbox file is untouched.
    assert_eq!(
        std::fs::read_to_string(dir.join("secret.md")).unwrap(),
        "- [ ] pwned\n"
    );

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn test_read_spec_file_returns_raw_content() {
    let dir = create_temp_repo();
    write_epic(
        &dir,
        "e",
        &VALID_EPIC_README.replace("support-project-management", "e"),
    );

    let content = read_spec_file(&dir, "e/README.md").unwrap();
    assert!(content.starts_with("---"));
    assert!(content.contains("title: Support Project Management"));
}

#[test]
fn test_write_spec_file_round_trip() {
    let dir = create_temp_repo();
    let new_content = "---\nprd: prd-new\nepic: e\nstatus: proposed\ndescription: d\n---\n\n# PRD — New\n\n## Phases\n\n### Phase 1 — Do it\n- [ ] Task\n";

    write_spec_file(&dir, "e/prd-new.md", new_content).unwrap();

    let read_back = read_spec_file(&dir, "e/prd-new.md").unwrap();
    assert_eq!(read_back, new_content);

    // And it parses cleanly as a PRD.
    let prd_path = dir.join("docs").join("epics").join("e").join("prd-new.md");
    let prd = parse_prd(&prd_path).unwrap();
    assert_eq!(prd.slug, "prd-new");
    assert_eq!(prd.phases.len(), 1);
}

#[test]
fn test_read_spec_file_missing_errors() {
    let dir = create_temp_repo();
    assert!(read_spec_file(&dir, "nope/missing.md").is_err());
}

#[test]
fn test_write_spec_file_rejects_non_md() {
    let dir = create_temp_repo();
    let err = write_spec_file(&dir, "e/script.sh", "#!/bin/sh");
    assert!(err.is_err());
}

#[test]
fn test_read_spec_file_rejects_traversal() {
    let dir = create_temp_repo();
    // Create a file outside docs/epics/ to attempt reading.
    std::fs::write(dir.join("secret.md"), "secret").unwrap();
    // `../secret.md` resolves outside docs/epics/.
    let err = read_spec_file(&dir, "../secret.md");
    assert!(err.is_err());
}

#[test]
fn test_write_spec_file_rejects_traversal() {
    let dir = create_temp_repo();
    let err = write_spec_file(&dir, "../../etc/evil.md", "pwned");
    assert!(err.is_err());
}
