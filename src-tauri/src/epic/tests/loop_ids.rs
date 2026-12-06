use super::fixtures::{create_temp_repo, write_epic, write_prd, VALID_EPIC_README};
use crate::epic::prd_markdown::{is_valid_loop_id_shape, parse_phase_loops};
use crate::epic::{
    assign_loop_id, find_replacement_loop_id, generate_loop_id, validate_loop_ids, LoopIdDiagKind,
    LoopLocation,
};
use crate::error::AppError;
use std::path::Path;

#[test]
fn replacement_lookup_requires_exact_origin_and_title() {
    let dir = create_temp_repo();
    write_epic(
        &dir,
        "e",
        &VALID_EPIC_README.replace("support-project-management", "e"),
    );
    write_prd(
            &dir,
            "e",
            "prd-a.md",
            "---\nprd: prd-a\nepic: e\nstatus: proposed\ndescription: d\n---\n\n# A\n\n## Phases\n\n### Phase 1 — Build\n- [ ] `new-id/task` Do it\n",
        );
    let prior = LoopLocation {
        epic: "e".into(),
        prd: "prd-a".into(),
        phase: "Phase 1 — Build".into(),
        title: "Do it".into(),
    };
    assert_eq!(
        find_replacement_loop_id(&dir, &prior).as_deref(),
        Some("new-id/task")
    );

    let renamed = LoopLocation {
        title: "Old title".into(),
        ..prior
    };
    assert_eq!(find_replacement_loop_id(&dir, &renamed), None);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn test_is_valid_loop_id_shape() {
    for valid in ["a/b", "epics-view/promote-loop", "ns1/slug-2", "x/y"] {
        assert!(is_valid_loop_id_shape(valid), "{valid} should be valid");
    }
    for invalid in [
        "nodashnoslash",
        "/slug",
        "ns/",
        "a/b/c",
        "Upper/lower",
        "ns/slu_g",
        "ns/slu.g",
        "",
    ] {
        assert!(
            !is_valid_loop_id_shape(invalid),
            "{invalid} should be invalid"
        );
    }
}

#[test]
fn test_generate_loop_id_no_collision() {
    let id = generate_loop_id("overnight-orchestration", "Simple Title", &[]);
    assert_eq!(id, "overnight-orchestration/simple-title");
}

#[test]
fn test_generate_loop_id_one_collision() {
    let existing = vec!["assign-loop-id/simple-title".to_string()];
    let id = generate_loop_id("assign-loop-id", "Simple Title", &existing);
    assert_eq!(id, "assign-loop-id/simple-title-2");
}

#[test]
fn test_generate_loop_id_multiple_collisions() {
    let existing = vec![
        "assign-loop-id/simple-title".to_string(),
        "assign-loop-id/simple-title-2".to_string(),
        "assign-loop-id/simple-title-3".to_string(),
    ];
    let id = generate_loop_id("assign-loop-id", "Simple Title", &existing);
    assert_eq!(id, "assign-loop-id/simple-title-4");
}

#[test]
fn test_generate_loop_id_kebab_cases_title() {
    let id = generate_loop_id(
        "assign-loop-id",
        "  Rewrite the Checklist Line: (locate & fix!)  ",
        &[],
    );
    assert_eq!(id, "assign-loop-id/rewrite-the-checklist-line-locate-fix");
}

#[test]
fn test_assign_loop_id_rewrites_line_preserving_rest_unchecked() {
    let dir = create_temp_repo();
    let body = "\
---
prd: prd-a
epic: e
status: proposed
description: >
  d
---

# PRD — A

## Phases

### Phase 1 — P
- [ ] `e/one` Already has an id
- [ ] Legacy item needing an id
- [x] Another checked item
";
    write_prd(&dir, "e", "prd-a.md", body);

    let assigned = assign_loop_id(&dir, "e", "prd-a.md", "Legacy item needing an id")
        .expect("should assign an id");
    assert_eq!(assigned, "e/legacy-item-needing-an-id");

    let new_content =
        std::fs::read_to_string(dir.join("docs").join("epics").join("e").join("prd-a.md")).unwrap();
    let expected = body.replace(
        "- [ ] Legacy item needing an id",
        "- [ ] `e/legacy-item-needing-an-id` Legacy item needing an id",
    );
    assert_eq!(
        new_content, expected,
        "only the target line should change; every other line stays byte-for-byte"
    );

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn test_assign_loop_id_preserves_checked_state() {
    let dir = create_temp_repo();
    let body = "\
---
prd: prd-a
epic: e
status: proposed
description: >
  d
---

## Phases

### Phase 1 — P
- [x] Legacy checked item
";
    write_prd(&dir, "e", "prd-a.md", body);

    assign_loop_id(&dir, "e", "prd-a.md", "Legacy checked item").unwrap();

    let new_content =
        std::fs::read_to_string(dir.join("docs").join("epics").join("e").join("prd-a.md")).unwrap();
    assert!(
        new_content.contains("- [x] `e/legacy-checked-item` Legacy checked item"),
        "checked state should be preserved, got: {new_content}"
    );

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn test_assign_loop_id_rejects_when_already_has_id() {
    let dir = create_temp_repo();
    let body = "\
---
prd: prd-a
epic: e
status: proposed
description: >
  d
---

## Phases

### Phase 1 — P
- [ ] `e/one` Already has an id
";
    write_prd(&dir, "e", "prd-a.md", body);

    let err = assign_loop_id(&dir, "e", "prd-a.md", "Already has an id")
        .expect_err("should reject a loop that already has an id");
    assert!(matches!(err, AppError::Conflict(_)));

    let new_content =
        std::fs::read_to_string(dir.join("docs").join("epics").join("e").join("prd-a.md")).unwrap();
    assert_eq!(new_content, body);

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn test_assign_loop_id_loop_not_found_errors() {
    let dir = create_temp_repo();
    let body = "\
---
prd: prd-a
epic: e
status: proposed
description: >
  d
---

## Phases

### Phase 1 — P
- [ ] Some other item
";
    write_prd(&dir, "e", "prd-a.md", body);

    let err = assign_loop_id(&dir, "e", "prd-a.md", "Does not exist")
        .expect_err("should error when the loop title is not found");
    assert!(matches!(err, AppError::ProjectNotFound(_)));

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn test_assign_loop_id_collision_scoped_to_epic() {
    let dir = create_temp_repo();
    write_epic(
        &dir,
        "e",
        &VALID_EPIC_README.replace("support-project-management", "e"),
    );
    write_prd(
        &dir,
        "e",
        "prd-a.md",
        "---\nprd: prd-a\nepic: e\nstatus: proposed\ndescription: >\n  d\n---\n\n\
             ## Phases\n\n### Phase 1 — P\n\
             - [ ] `e/dup` Existing loop\n",
    );
    write_prd(
        &dir,
        "e",
        "prd-b.md",
        "---\nprd: prd-b\nepic: e\nstatus: proposed\ndescription: >\n  d\n---\n\n\
             ## Phases\n\n### Phase 1 — P\n\
             - [ ] Dup\n",
    );

    let assigned = assign_loop_id(&dir, "e", "prd-b.md", "Dup").unwrap();
    assert_eq!(assigned, "e/dup-2");

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn test_assign_loop_id_round_trips_against_real_repo_prd() {
    let real_path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("docs")
        .join("epics")
        .join("optimization")
        .join("prd-memory-hygiene.md");
    let original = std::fs::read_to_string(&real_path)
        .expect("this repo's own prd-memory-hygiene.md must exist");
    let (doctored, title) = original
        .lines()
        .find_map(|l| {
            let rest = l
                .strip_prefix("- [ ] ")
                .or_else(|| l.strip_prefix("- [x] "))?;
            let title = match rest.strip_prefix('`') {
                Some(after) => after.split('`').nth(1)?.trim_start(),
                None => rest,
            };
            (!title.is_empty()).then(|| {
                let doctored = original.replacen(l, &format!("- [ ] {title}"), 1);
                (doctored, title.to_string())
            })
        })
        .expect("real PRD must contain at least one checklist item");

    let dir = create_temp_repo();
    write_prd(&dir, "optimization", "prd-memory-hygiene.md", &doctored);

    let assigned = assign_loop_id(&dir, "optimization", "prd-memory-hygiene.md", &title)
        .expect("should assign an id to the real, id-less checklist line");

    let new_content = std::fs::read_to_string(
        dir.join("docs")
            .join("epics")
            .join("optimization")
            .join("prd-memory-hygiene.md"),
    )
    .unwrap();

    let expected = doctored.replacen(
        &format!("- [ ] {title}"),
        &format!("- [ ] `{assigned}` {title}"),
        1,
    );
    assert_eq!(
        new_content, expected,
        "every line but the target must be byte-for-byte unchanged against the real file"
    );

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn test_parse_phase_loops_extracts_well_formed_id() {
    let loops = parse_phase_loops(
        "- [ ] `epics-view/promote-loop` Add the Promote button\n\
             - [x] `epics-view/clobber-guard` Prevent replacing an active loop\n\
             - [ ] Legacy item with no id\n"
            .lines(),
    );
    assert_eq!(loops.len(), 3);
    assert_eq!(loops[0].id.as_deref(), Some("epics-view/promote-loop"));
    assert_eq!(loops[0].title, "Add the Promote button");
    assert!(!loops[0].checked);
    assert_eq!(loops[1].id.as_deref(), Some("epics-view/clobber-guard"));
    assert_eq!(loops[1].title, "Prevent replacing an active loop");
    assert!(loops[1].checked);
    assert!(loops[2].id.is_none());
    assert_eq!(loops[2].title, "Legacy item with no id");
}

#[test]
fn test_parse_phase_loops_malformed_id_falls_back_to_legacy() {
    let loops = parse_phase_loops("- [ ] `Bad_ID/x` Do thing".lines());
    assert_eq!(loops.len(), 1);
    assert!(loops[0].id.is_none());
    assert_eq!(loops[0].title, "`Bad_ID/x` Do thing");
}

#[test]
fn test_validate_loop_ids_clean() {
    let dir = create_temp_repo();
    write_prd(
        &dir,
        "e",
        "prd-a.md",
        "---\nprd: prd-a\nepic: e\nstatus: proposed\ndescription: >\n  d\n---\n\n\
             ## Phases\n\n### Phase 1 — P\n\
             - [ ] `prd-a/one` One\n\
             - [x] `prd-a/two` Two\n",
    );
    let diags = validate_loop_ids(&dir);
    assert!(diags.is_empty(), "expected no diagnostics, got {diags:?}");
}

#[test]
fn test_validate_loop_ids_flags_malformed_with_file_and_line() {
    let dir = create_temp_repo();
    write_prd(
        &dir,
        "e",
        "prd-a.md",
        "---\nprd: prd-a\nepic: e\nstatus: proposed\ndescription: >\n  d\n---\n\n\
             ## Phases\n\n### Phase 1 — P\n\
             - [ ] `Bad_ID/x` One\n\
             - [ ] `prd-a/two` Two\n",
    );
    let diags = validate_loop_ids(&dir);
    assert_eq!(diags.len(), 1, "got {diags:?}");
    assert_eq!(diags[0].kind, LoopIdDiagKind::Malformed);
    assert_eq!(diags[0].id, "Bad_ID/x");
    assert_eq!(diags[0].file, "e/prd-a.md");
    assert_eq!(diags[0].line, 12);
}

#[test]
fn test_validate_loop_ids_flags_duplicate_across_prds() {
    let dir = create_temp_repo();
    for filename in ["prd-a.md", "prd-b.md"] {
        write_prd(
            &dir,
            "e",
            filename,
            "---\nprd: x\nepic: e\nstatus: proposed\ndescription: >\n  d\n---\n\n\
                 ## Phases\n\n### Phase 1 — P\n- [ ] `shared/loop` Do it\n",
        );
    }
    let diags = validate_loop_ids(&dir);
    let dups: Vec<_> = diags
        .iter()
        .filter(|d| d.kind == LoopIdDiagKind::Duplicate)
        .collect();
    assert_eq!(dups.len(), 2, "both occurrences should be reported");
    let files: Vec<_> = dups.iter().map(|d| d.file.as_str()).collect();
    assert!(files.contains(&"e/prd-a.md"));
    assert!(files.contains(&"e/prd-b.md"));
    assert!(dups.iter().all(|d| d.id == "shared/loop"));
}

#[test]
fn test_validate_loop_ids_ignores_prose_code_identifier() {
    let dir = create_temp_repo();
    write_prd(
        &dir,
        "e",
        "prd-a.md",
        "---\nprd: prd-a\nepic: e\nstatus: proposed\ndescription: >\n  d\n---\n\n\
             ## Phases\n\n### Phase 1 — P\n\
             - [ ] `get_epics` enriches each item\n\
             - [ ] `EpicsView.tsx` renders the view\n",
    );
    let diags = validate_loop_ids(&dir);
    assert!(
        diags.is_empty(),
        "prose code identifiers must not be flagged, got {diags:?}"
    );
}

#[test]
fn test_validate_loop_ids_ignores_legacy_and_fenced_examples() {
    let dir = create_temp_repo();
    write_prd(
        &dir,
        "e",
        "prd-a.md",
        "---\nprd: prd-a\nepic: e\nstatus: proposed\ndescription: >\n  d\n---\n\n\
             ## Authoring format\n\n\
             ```markdown\n\
             - [ ] `fenced/example` not a real loop\n\
             ```\n\n\
             ## Phases\n\n### Phase 1 — P\n\
             - [ ] Legacy item with no id\n\
             - [ ] `prd-a/real` Real\n",
    );
    let diags = validate_loop_ids(&dir);
    assert!(
        diags.is_empty(),
        "fenced example + legacy item must be ignored, got {diags:?}"
    );
}
