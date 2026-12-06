use std::path::{Path, PathBuf};

pub(super) fn create_temp_repo() -> PathBuf {
    let dir = std::env::temp_dir().join(format!("loopdeck-epic-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(dir.join("docs").join("epics")).unwrap();
    dir
}

pub(super) fn write_epic(repo: &Path, slug: &str, readme: &str) {
    let dir = repo.join("docs").join("epics").join(slug);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("README.md"), readme).unwrap();
}

pub(super) fn write_prd(repo: &Path, epic_slug: &str, filename: &str, body: &str) {
    let dir = repo.join("docs").join("epics").join(epic_slug);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(filename), body).unwrap();
}

pub(super) const VALID_EPIC_README: &str = "\
---
title: Support Project Management
slug: support-project-management
milestone: \"0.2.0\"
status: in_progress
started: 2026-07-08
owner: Suprie
description: >
  Introduce an Epic hierarchy so a human can structure a large feature as a
  reviewable spec in docs/epics/.
---

# Epic — Support Project Management

## Motivation

Some prose about why.
";

pub(super) const VALID_PRD: &str = "\
---
prd: prd-spec-layer
epic: support-project-management
milestone: \"0.2.0\"
status: proposed
description: >
  Define the on-disk format for the spec layer and build the parser.
---

# PRD — Spec Layer

## Overview

Prose here.

## Phases

### Phase 1 — Core structs and parser
- [ ] Define Epic and Prd structs
- [x] Implement frontmatter extractor
- [ ] Write unit tests

### Phase 2 — Bootstrap and integration
- [ ] Add docs/epics/ to bootstrap
- [ ] Register Tauri commands
";
