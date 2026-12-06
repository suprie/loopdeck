use super::fixtures::{create_temp_repo, write_epic, write_prd, VALID_EPIC_README, VALID_PRD};
use crate::epic::prd_markdown::{parse_prd_phases, split_frontmatter};
use crate::epic::{epics_by_milestone, parse_epic_readme, parse_epics, parse_prd};
use std::path::Path;

#[test]
fn test_split_frontmatter_present() {
    let content = "---\nfoo: bar\n---\n\n# Body\n";
    let (fm, body) = split_frontmatter(content).unwrap();
    assert_eq!(fm, "foo: bar");
    assert_eq!(body, "\n# Body\n");
}

#[test]
fn test_split_frontmatter_absent() {
    assert!(split_frontmatter("# No frontmatter\n\nbody").is_none());
}

#[test]
fn test_split_frontmatter_crlf() {
    let content = "---\r\nfoo: bar\r\n---\r\nbody line\r\n";
    let (fm, body) = split_frontmatter(content).unwrap();
    assert_eq!(fm, "foo: bar\r");
    assert!(body.starts_with("body line"));
}

#[test]
fn test_split_frontmatter_closing_at_eof() {
    let content = "---\nfoo: bar\n---";
    let (fm, body) = split_frontmatter(content).unwrap();
    assert_eq!(fm, "foo: bar");
    assert_eq!(body, "");
}

#[test]
fn test_parse_epic_readme_valid() {
    let dir = create_temp_repo();
    let readme_path = dir
        .join("docs")
        .join("epics")
        .join("support-project-management")
        .join("README.md");
    std::fs::create_dir_all(readme_path.parent().unwrap()).unwrap();
    std::fs::write(&readme_path, VALID_EPIC_README).unwrap();

    let epic = parse_epic_readme(&readme_path).unwrap();
    assert_eq!(epic.slug, "support-project-management");
    assert_eq!(epic.title, "Support Project Management");
    assert_eq!(epic.milestone, "0.2.0");
    assert_eq!(epic.status, "in_progress");
    assert!(epic.description.contains("Epic hierarchy"));
    assert_eq!(epic.started.as_deref(), Some("2026-07-08"));
    assert_eq!(epic.owner.as_deref(), Some("Suprie"));
    assert_eq!(epic.completed, None);
    assert!(epic.prds.is_empty());

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn test_parse_epic_readme_milestone_stays_string() {
    let dir = create_temp_repo();
    let readme = "\
---
title: T
slug: t
milestone: \"0.2.0\"
status: proposed
description: d
---
# T
";
    let readme_path = dir.join("docs").join("epics").join("t").join("README.md");
    std::fs::create_dir_all(readme_path.parent().unwrap()).unwrap();
    std::fs::write(&readme_path, readme).unwrap();

    let epic = parse_epic_readme(&readme_path).unwrap();
    assert_eq!(epic.milestone, "0.2.0");

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn test_parse_epic_readme_missing_required_field_errors() {
    let dir = create_temp_repo();
    // No `status` field — required.
    let readme = "\
---
title: T
slug: t
milestone: \"0.2.0\"
description: d
---
# T
";
    let readme_path = dir.join("docs").join("epics").join("t").join("README.md");
    std::fs::create_dir_all(readme_path.parent().unwrap()).unwrap();
    std::fs::write(&readme_path, readme).unwrap();

    let err = parse_epic_readme(&readme_path);
    assert!(err.is_err(), "missing required field should error");

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn test_parse_epic_readme_missing_frontmatter_errors() {
    let dir = create_temp_repo();
    let readme_path = dir.join("docs").join("epics").join("t").join("README.md");
    std::fs::create_dir_all(readme_path.parent().unwrap()).unwrap();
    std::fs::write(&readme_path, "# T\n\nno frontmatter at all\n").unwrap();

    let err = parse_epic_readme(&readme_path);
    assert!(err.is_err());

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn test_parse_epic_readme_ignores_extras() {
    let dir = create_temp_repo();
    let readme = "\
---
title: T
slug: t
milestone: \"0.2.0\"
status: proposed
description: d
custom_field: whatever
another: 123
---
# T
";
    let readme_path = dir.join("docs").join("epics").join("t").join("README.md");
    std::fs::create_dir_all(readme_path.parent().unwrap()).unwrap();
    std::fs::write(&readme_path, readme).unwrap();

    // Extra fields are ignored, not rejected.
    let epic = parse_epic_readme(&readme_path).unwrap();
    assert_eq!(epic.slug, "t");

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn test_parse_prd_valid_multi_phase() {
    let dir = create_temp_repo();
    let prd_path = dir
        .join("docs")
        .join("epics")
        .join("support-project-management")
        .join("prd-spec-layer.md");
    std::fs::create_dir_all(prd_path.parent().unwrap()).unwrap();
    std::fs::write(&prd_path, VALID_PRD).unwrap();

    let prd = parse_prd(&prd_path).unwrap();
    assert_eq!(prd.slug, "prd-spec-layer");
    assert_eq!(prd.epic, "support-project-management");
    assert_eq!(prd.status, "proposed");
    assert_eq!(prd.file, "prd-spec-layer.md");
    assert_eq!(prd.milestone.as_deref(), Some("0.2.0"));
    assert_eq!(prd.phases.len(), 2);

    assert_eq!(prd.phases[0].name, "Phase 1 — Core structs and parser");
    assert_eq!(prd.phases[0].loops.len(), 3);
    assert_eq!(prd.phases[0].loops[0].title, "Define Epic and Prd structs");
    assert!(!prd.phases[0].loops[0].checked);
    assert_eq!(
        prd.phases[0].loops[1].title,
        "Implement frontmatter extractor"
    );
    assert!(prd.phases[0].loops[1].checked);

    assert_eq!(prd.phases[1].name, "Phase 2 — Bootstrap and integration");
    assert_eq!(prd.phases[1].loops.len(), 2);
    assert!(!prd.phases[1].loops[0].checked);

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn test_parse_prd_missing_phases_section_is_lenient() {
    let dir = create_temp_repo();
    let body = "\
---
prd: prd-x
epic: e
status: proposed
description: d
---

# PRD — X

## Overview

No phases section at all.
";
    let prd_path = dir.join("docs").join("epics").join("e").join("prd-x.md");
    std::fs::create_dir_all(prd_path.parent().unwrap()).unwrap();
    std::fs::write(&prd_path, body).unwrap();

    let prd = parse_prd(&prd_path).unwrap();
    assert!(prd.phases.is_empty());

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn test_parse_prd_missing_required_field_errors() {
    let dir = create_temp_repo();
    let body = "\
---
prd: prd-x
epic: e
description: d
---
# PRD — X
";
    let prd_path = dir.join("docs").join("epics").join("e").join("prd-x.md");
    std::fs::create_dir_all(prd_path.parent().unwrap()).unwrap();
    std::fs::write(&prd_path, body).unwrap();

    assert!(parse_prd(&prd_path).is_err());

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn test_parse_epics_missing_dir_returns_empty() {
    let dir = std::env::temp_dir().join(format!("loopdeck-epic-none-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    // No docs/epics/.
    assert!(parse_epics(&dir).is_empty());
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn test_parse_epics_empty_dir_returns_empty() {
    let dir = create_temp_repo();
    // docs/epics/ exists but is empty.
    assert!(parse_epics(&dir).is_empty());
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn test_parse_epics_nests_prds_under_epic() {
    let dir = create_temp_repo();
    write_epic(&dir, "support-project-management", VALID_EPIC_README);
    write_prd(
        &dir,
        "support-project-management",
        "prd-spec-layer.md",
        VALID_PRD,
    );
    write_prd(
        &dir,
        "support-project-management",
        "prd-epics-view.md",
        &VALID_PRD.replace("prd-spec-layer", "prd-epics-view"),
    );

    let epics = parse_epics(&dir);
    assert_eq!(epics.len(), 1);
    let epic = &epics[0];
    assert_eq!(epic.slug, "support-project-management");
    assert_eq!(epic.prds.len(), 2);
    // Sorted by filename.
    assert_eq!(epic.prds[0].file, "prd-epics-view.md");
    assert_eq!(epic.prds[1].file, "prd-spec-layer.md");

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn test_parse_epics_orders_prds_by_readme_index_not_filename() {
    let dir = create_temp_repo();
    // "prd-epics-view" is alphabetically first, but the README's PRD
    // Index table lists prd-spec-layer first — that order must win.
    let readme = format!(
        "{VALID_EPIC_README}\n## PRD Index\n\n\
             | PRD | Covers |\n|-----|--------|\n\
             | [prd-spec-layer.md](./prd-spec-layer.md) | Spec layer |\n\
             | [prd-epics-view.md](./prd-epics-view.md) | Epics view |\n"
    );
    write_epic(&dir, "support-project-management", &readme);
    write_prd(
        &dir,
        "support-project-management",
        "prd-epics-view.md",
        &VALID_PRD.replace("prd-spec-layer", "prd-epics-view"),
    );
    write_prd(
        &dir,
        "support-project-management",
        "prd-spec-layer.md",
        VALID_PRD,
    );

    let epics = parse_epics(&dir);
    let epic = &epics[0];
    assert_eq!(epic.prds[0].file, "prd-spec-layer.md");
    assert_eq!(epic.prds[1].file, "prd-epics-view.md");

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn test_read_prds_never_writes_order_on_its_own() {
    // read_prds (and therefore parse_epics) must stay read-only: a
    // caller as innocuous as a repeated dashboard refresh, or a test
    // that dogfoods the real repo, must never mutate PRD files on disk.
    let dir = create_temp_repo();
    write_epic(&dir, "e", VALID_EPIC_README);
    write_prd(&dir, "e", "prd-a.md", VALID_PRD);

    let _ = parse_epics(&dir);
    let _ = parse_epics(&dir);

    let content =
        std::fs::read_to_string(dir.join("docs").join("epics").join("e").join("prd-a.md")).unwrap();
    assert!(!content.contains("order:"));

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn test_parse_epics_skips_malformed_and_keeps_good() {
    let dir = create_temp_repo();
    // Good epic.
    write_epic(
        &dir,
        "good-epic",
        &VALID_EPIC_README.replace("support-project-management", "good-epic"),
    );
    // Bad epic: no frontmatter.
    write_epic(&dir, "bad-epic", "# Bad\n\nno frontmatter\n");

    let epics = parse_epics(&dir);
    assert_eq!(epics.len(), 1);
    assert_eq!(epics[0].slug, "good-epic");

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn test_parse_epics_skips_dir_without_readme() {
    let dir = create_temp_repo();
    write_epic(
        &dir,
        "has-readme",
        &VALID_EPIC_README.replace("support-project-management", "has-readme"),
    );
    // A directory with no README.md.
    std::fs::create_dir_all(dir.join("docs").join("epics").join("no-readme")).unwrap();

    let epics = parse_epics(&dir);
    assert_eq!(epics.len(), 1);
    assert_eq!(epics[0].slug, "has-readme");

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn test_epics_by_milestone_groups_and_orders() {
    let dir = create_temp_repo();
    let mk = |slug: &str, milestone: &str| {
        write_epic(
            &dir,
            slug,
            &format!(
                "\
---
title: {t}
slug: {slug}
milestone: \"{ms}\"
status: proposed
description: d
---
# {t}
",
                t = slug,
                ms = milestone
            ),
        );
    };
    mk("beta", "0.3.0");
    mk("alpha", "0.2.0");
    mk("gamma", "0.2.0");

    let map = epics_by_milestone(&dir);
    // BTreeMap orders keys: "0.2.0" < "0.3.0".
    let keys: Vec<&String> = map.keys().collect();
    assert_eq!(keys, vec!["0.2.0", "0.3.0"]);
    assert_eq!(map["0.2.0"].len(), 2);
    assert_eq!(map["0.3.0"].len(), 1);

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn test_epics_by_milestone_unmilestoned_bucket() {
    let dir = create_temp_repo();
    // Empty milestone string.
    let readme = "\
---
title: T
slug: t
milestone: \"\"
status: proposed
description: d
---
# T
";
    write_epic(&dir, "t", readme);

    let map = epics_by_milestone(&dir);
    assert!(map.contains_key("Unmilestoned"));
    assert_eq!(map["Unmilestoned"].len(), 1);

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn test_dogfood_parses_this_repos_epic() {
    // CARGO_MANIFEST_DIR = <repo>/src-tauri; the repo root is its parent.
    let repo_root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("CARGO_MANIFEST_DIR should have a parent");
    let epics = parse_epics(repo_root);

    let epic = epics
        .iter()
        .find(|e| e.slug == "support-project-management")
        .unwrap_or_else(|| {
            panic!(
                "expected support-project-management epic, found slugs: {:?}",
                epics.iter().map(|e| &e.slug).collect::<Vec<_>>()
            )
        });

    assert_eq!(epic.milestone, "0.2.0");
    assert_eq!(epic.prds.len(), 5, "expected the five PRDs to parse");
    for prd in &epic.prds {
        assert!(
            !prd.phases.is_empty(),
            "PRD {} should have at least one phase",
            prd.slug
        );
        assert_eq!(prd.epic, "support-project-management");
    }

    let structured_state = epic
        .prds
        .iter()
        .find(|p| p.slug == "prd-structured-execution-state")
        .expect("0.2.1 structured-execution-state PRD should parse");
    let all_ids: Vec<&str> = structured_state
        .phases
        .iter()
        .flat_map(|ph| ph.loops.iter())
        .filter_map(|l| l.id.as_deref())
        .collect();
    assert!(
        all_ids
            .iter()
            .any(|id| *id == "structured-state/parse-loop-id"),
        "0.2.1 PRD loops should expose parsed IDs, got {all_ids:?}"
    );
    assert!(
        !all_ids.is_empty() && all_ids.iter().all(|id| !id.is_empty()),
        "ID'd loops should have non-empty IDs, got {all_ids:?}"
    );

    // Every loop across all PRDs carries a stable ID — the repo is fully on
    // the 0.2.1 format (the 0.2.0 PRDs were migrated). Legacy ID-less items
    // live only in the unit-test fixtures, not in this repo's specs.
    for prd in &epic.prds {
        for ph in &prd.phases {
            for l in &ph.loops {
                assert!(
                    l.id.is_some(),
                    "loop in {} should carry a stable ID: {:?}",
                    prd.slug,
                    l.title
                );
            }
        }
    }
}

#[test]
fn test_done_in_history_marks_matching_loop() {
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

    let loops_md = "\
# Loops

## Current

_No active loop._

## Next Steps

## History

### 2026-07-01 — Implement frontmatter extractor
- **Status**: completed
- **Completed**: 2026-07-02
";
    std::fs::create_dir_all(dir.join(".loopdeck")).unwrap();
    std::fs::write(dir.join(".loopdeck").join("loops.md"), loops_md).unwrap();

    let epics = parse_epics(&dir);
    let prd = &epics[0].prds[0];
    let phase1 = &prd.phases[0];
    assert!(
        phase1.loops[1].done_in_history,
        "matching title should be done"
    );
    assert!(
        !phase1.loops[0].done_in_history,
        "non-matching title should not be done"
    );

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn test_done_in_history_no_history_leaves_all_false() {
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
    // No .loopdeck/loops.md at all.
    let epics = parse_epics(&dir);
    let prd = &epics[0].prds[0];
    assert!(prd
        .phases
        .iter()
        .all(|p| p.loops.iter().all(|l| !l.done_in_history)));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn test_parse_prd_phases_ignores_fenced_phases_example() {
    // A PRD that documents the format with a fenced ```markdown `## Phases`
    // example must not have that fenced block shadow the real `## Phases`
    // section (prd-spec-layer does exactly this).
    let body = "\
## Format

```markdown
## Phases

### Phase 1 — Example
- [ ] `ns/placebo` Not a real loop
```

## Phases

### Phase 1 — Real
- [ ] `ns/real-one` The real loop
";
    let phases = parse_prd_phases(body);
    assert_eq!(
        phases.len(),
        1,
        "only the real (unfenced) Phases section counts"
    );
    assert_eq!(phases[0].name, "Phase 1 — Real");
    assert_eq!(phases[0].loops.len(), 1);
    assert_eq!(phases[0].loops[0].id.as_deref(), Some("ns/real-one"));
}
