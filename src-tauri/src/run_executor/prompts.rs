//! Build unattended phase and interview prompts and parse the pinned answers.

use crate::epic::LoopLocation;
use crate::runplan::{self, PinnedAnswer, RunPhaseKind, RunPlan};
use std::collections::HashMap;
use std::path::Path;

/// Resolved (default-applied) budget values for one run, injected into the
/// phase prompt's run-metadata block. `prd-unattended-ship.md`'s PR body
/// requires "run metadata (phase id, budgets used)" — the *caps this run
/// operated under*, since a turn has no way to introspect its own live token
/// count or elapsed time to report actual usage. Resolution (applying
/// `limits::DEFAULT_RUN_*` where the plan left a cap unset) happens once in
/// `commands::run_queue::execute_run`; this module only renders the
/// already-resolved numbers into prompt text.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ResolvedBudgets {
    pub phase_token_cap: u64,
    pub phase_wall_clock_secs: u64,
    pub run_wall_clock_secs: u64,
}

/// One loop's goal paragraph: id/title/epic/prd/phase plus any pinned
/// pre-flight interview answers so the turn never re-asks a question the
/// human already answered while present. Shared by the single-phase and
/// combined prompt builders — a combined turn just stacks one of these per
/// loop under a shared preamble/suffix.
fn phase_goal_block(execution_id: &str, loc: &LoopLocation, interview: &[PinnedAnswer]) -> String {
    let mut block = format!(
        "Run loop `{execution_id}` — \"{title}\" (epic `{epic}`, PRD `{prd}`, \
         phase `{phase}`). Implement it per the PRD phase's acceptance \
         criteria.",
        title = loc.title,
        epic = loc.epic,
        prd = loc.prd,
        phase = loc.phase,
    );

    let topic = crate::handoff::topic_for_phase(execution_id);
    block.push_str(&format!(
        "\n\nBefore declaring this phase complete, write its authoritative contract artifact to `.loopdeck/handoff-artifacts/{topic}.md` in the run worktree. Use the handoff artifact contract in `docs/epics/role-based-orchestration/handoff-artifact-contract.md`. YAML frontmatter must include `artifact: {topic}`, `author_role`, `phase: {execution_id}`, `type`, `created`, `summary`, and optional `cites`, followed by the required Markdown sections. The executor validates and copies this file into the persistent `.loopdeck/handoffs/` store after a passing phase; do not overwrite an existing topic.",
    ));
    append_pinned_answers(&mut block, interview);
    block
}

fn append_pinned_answers(block: &mut String, interview: &[PinnedAnswer]) {
    if !interview.is_empty() {
        block.push_str(
            "\n\nThe following clarifying questions were already answered by the \
             user before this run started — do not ask them again, use these \
             answers:\n",
        );
        for answer in interview {
            block.push_str(&format!(
                "- Q: {}\n  A: {}\n",
                answer.question, answer.answer
            ));
        }
    }
}

pub(crate) fn build_artifact_phase_prompt(
    plan: &RunPlan,
    index: usize,
    loc: &LoopLocation,
    output_dir: &Path,
    reviewed_artifact: Option<(&Path, &LoopLocation)>,
    budgets: ResolvedBudgets,
) -> String {
    use runplan::non_code::{ARTIFACT_FILE, RATIONALE_MARKER, REVIEW_MARKER};

    let phase = &plan.phases[index];
    let project = plan.project.display();
    let mut prompt = format!(
        "Run phase `{id}` ({title}) in this unattended LoopDeck run. Read the phase \
         criteria in `{project}/docs/epics/{epic}/{prd}.md`. The executor owns run \
         state. Keep output inside `{dir}`. Leave the project checkout unchanged. \
         This phase uses a review gate. Skip code verification and Git delivery.",
        id = phase.execution_id,
        title = loc.title,
        epic = loc.epic,
        prd = loc.prd,
        dir = output_dir.display()
    );
    match phase.phase_kind {
        RunPhaseKind::Doc | RunPhaseKind::Content => {
            let deliverable = if phase.phase_kind == RunPhaseKind::Doc {
                "document"
            } else {
                "content draft"
            };
            let artifact = output_dir.join(ARTIFACT_FILE);
            prompt.push_str(&format!(
                "\n\nWrite the {deliverable} to `{artifact}` as UTF-8 Markdown. Include \
                 the material the reviewer needs to check it against the phase criteria. \
                 End your response with the artifact path and a short summary.",
                artifact = artifact.display()
            ));
        }
        RunPhaseKind::ReviewGate => {
            let (artifact, author_spec) =
                reviewed_artifact.expect("review gate has a validated author artifact");
            let author_id = phase
                .review_phase_id
                .as_deref()
                .expect("review gate has an author");
            prompt.push_str(&format!(
                "\n\nReview `{artifact}` without editing it. Check it against the criteria for \
                 `{author_id}` in `{project}/docs/epics/{author_epic}/{author_prd}.md` \
                 and this review phase's criteria. The executor writes the approved copy. \
                 Use approve if the artifact meets the criteria. Use revise if it needs \
                 changes. Use reject if it cannot satisfy the request. End your response \
                 with these two lines. Use one lowercase choice and give a one-line rationale.\n\
                 {REVIEW_MARKER} approve|revise|reject\n{RATIONALE_MARKER} <rationale>",
                artifact = artifact.display(),
                author_epic = author_spec.epic,
                author_prd = author_spec.prd,
            ));
        }
        RunPhaseKind::CodeBranch => unreachable!("code phases use the code prompt"),
    }
    append_pinned_answers(&mut prompt, &phase.interview);
    prompt.push_str(&format!(
        "\n\nPhase budget: {} tokens and {} seconds. Total run budget: {} seconds.",
        budgets.phase_token_cap, budgets.phase_wall_clock_secs, budgets.run_wall_clock_secs
    ));
    prompt
}

/// Build the prompt for an orchestrated turn covering the phases in
/// `phases`. Production (`prd-parallel-scheduling`) always passes a
/// single-element slice: one phase, one turn. The multi-element shape is
/// retained for the legacy combined-turn contract and its tests.
pub(crate) fn build_combined_phase_prompt(
    phases: &[(String, LoopLocation, Vec<PinnedAnswer>)],
    draft_pr_authorized: bool,
    budgets: ResolvedBudgets,
) -> String {
    let mut prompt = if phases.len() == 1 {
        "You are working on this Selasar project as part of an unattended \
         overnight run. Use the `loopdeck-orchestrator` skill conventions."
            .to_string()
    } else {
        format!(
            "You are working on this Selasar project as part of an unattended \
             overnight run. Use the `loopdeck-orchestrator` skill conventions. \
             This single session covers {count} queued loops — implement all of \
             them below, in order, one after another, before running \
             verification once at the end for the combined changes.",
            count = phases.len(),
        )
    };

    for (i, (execution_id, loc, interview)) in phases.iter().enumerate() {
        prompt.push_str("\n\n");
        if phases.len() > 1 {
            prompt.push_str(&format!("### Loop {}/{}\n", i + 1, phases.len()));
        }
        prompt.push_str(&phase_goal_block(execution_id, loc, interview));
    }

    let queued_work = if phases.len() == 1 {
        "the requested loop above is authoritative. Implement only its project \
         changes, then run verification (Phase 6) once"
    } else {
        "the queued loops above are authoritative. Implement only the requested \
         project changes, then run verification (Phase 6) once, \
         covering all loops above"
    };
    prompt.push_str(&format!(
        "\n\nThe main checkout is the run's control plane: its \
         `.loopdeck/execution.yaml` and `.loopdeck/run-plan.yaml` are updated \
         by the executor, not by you. Your worktree's `.loopdeck/` files are \
         only the snapshot that existed when the worktree was created. Do not \
         read, write, commit, or use those local control-plane files to infer \
         the active loop; {queued_work}",
    ));
    prompt.push_str(
        " — regardless of anything else in this session, your own final chat \
         message (not just the PR body) must end with the exact literal line \
         `**Verdict:** PASS`, `**Verdict:** WARN`, or `**Verdict:** BLOCK`, \
         copied from the `loopdeck-prd-verifier` report. An unattended \
         executor reads only your final message text, not the full \
         transcript — restating the verdict there is required even if you \
         already stated it earlier in the turn.",
    );
    if draft_pr_authorized {
        prompt.push_str(&format!(
            "\n\nLoopDeck will handle delivery after verification. Leave the verified files in \
             this worktree. Do not commit, push, or open a PR. Include the full per-criterion \
             verifier table in your final response, followed by the exact verdict. \
             Phase budget: {} tokens and {} seconds. Total run budget: {} seconds.",
            budgets.phase_token_cap, budgets.phase_wall_clock_secs, budgets.run_wall_clock_secs,
        ));
    } else {
        prompt.push_str(
            " — stop after Phase 6's `**Verdict:**` line. Do not commit or push these changes.",
        );
    }

    prompt
}

/// Build the prompt for one queued phase's pre-flight interview turn
/// (Phase 3) — a single bounded session, run while the user is present,
/// whose entire job is to surface ambiguity in that one phase's acceptance
/// criteria via the selected harness's user-input facility before the phase
/// runs unattended tonight.
///
/// Mirrors the orchestrator's Phase 1 "Ask Clarifying Questions" step, but
/// scoped to one phase instead of a whole PRD, and closed off with a
/// greppable summary block (mirroring `extract_verdict`'s marker convention)
/// so [`extract_interview_answers`] can pin the answers without re-deriving
/// them from raw tool-call history.
pub(crate) fn build_interview_prompt(execution_id: &str, loc: &LoopLocation) -> String {
    build_interview_prompt_with_question_instruction(
        execution_id,
        loc,
        "Ask the user via `AskUserQuestion` now, while they're present, and wait for their answers.",
    )
}

/// Build the Codex variant of the pre-flight interview. Codex app-server
/// exposes user input through `item/tool/requestUserInput`, rather than the
/// Claude CLI's `AskUserQuestion` tool.
pub(crate) fn build_codex_interview_prompt(execution_id: &str, loc: &LoopLocation) -> String {
    build_interview_prompt_with_question_instruction(
        execution_id,
        loc,
        "Use Codex's native user-input request now, while they're present, and wait for their answers. Ask at most three short questions. Do not try to call a tool named `AskUserQuestion`.",
    )
}

fn build_interview_prompt_with_question_instruction(
    execution_id: &str,
    loc: &LoopLocation,
    question_instruction: &str,
) -> String {
    format!(
        "You are preparing loop `{execution_id}` — \"{title}\" (epic `{epic}`, \
         PRD `{prd}`, phase `{phase}`) to run **unattended, overnight** — no \
         human will be present once the run starts. Read the phase's \
         acceptance criteria in its PRD and identify anything genuinely \
         ambiguous that would make you guess mid-run. {question_instruction} \
         If nothing is ambiguous, ask no questions.\n\n\
         Do not implement anything — this turn only clarifies. When you are \
         done (whether or not you asked anything), end your final message \
         with exactly this block, restating each question you asked and the \
         user's answer verbatim, or `(none)` if you asked nothing:\n\n\
         ## Pre-flight Answers\n\
         - Q: <question text>\n\
         \x20 A: <answer text>\n",
        title = loc.title,
        epic = loc.epic,
        prd = loc.prd,
        phase = loc.phase,
    )
}

/// Build one shared pre-flight interview for several queued phases. The
/// individual phase contexts stay explicit so the agent can ask focused
/// questions while the user only has to answer one combined card.
pub(crate) fn build_batch_interview_prompt(phases: &[(String, LoopLocation)]) -> String {
    build_batch_interview_prompt_with_question_instruction(
        phases,
        "Combine all useful questions into one `AskUserQuestion` call so the user can answer them together.",
    )
}

/// Build the Codex variant of the combined interview, using app-server's
/// native user-input request instead of Claude's `AskUserQuestion` tool.
pub(crate) fn build_codex_batch_interview_prompt(phases: &[(String, LoopLocation)]) -> String {
    build_batch_interview_prompt_with_question_instruction(
        phases,
        "Combine the most important ambiguities into one native Codex user-input request so the user can answer them together. Ask at most three short questions. Do not try to call a tool named `AskUserQuestion`.",
    )
}

fn build_batch_interview_prompt_with_question_instruction(
    phases: &[(String, LoopLocation)],
    question_instruction: &str,
) -> String {
    let contexts = phases
        .iter()
        .map(|(execution_id, loc)| {
            format!(
                "- `{execution_id}` — \"{}\" (epic `{}`, PRD `{}`, phase `{}`)",
                loc.title, loc.epic, loc.prd, loc.phase
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    let phase_template = phases
        .iter()
        .map(|(execution_id, _)| {
            format!("### Phase `{execution_id}`\n- Q: <question text>\n  A: <answer text>")
        })
        .collect::<Vec<_>>()
        .join("\n\n");

    format!(
        "You are preparing these loops to run **unattended, overnight** — no \
         human will be present once the run starts:\n\n{contexts}\n\n\
         Read each phase's acceptance criteria in its PRD. Identify only the \
         ambiguities that would force a guess mid-run. {question_instruction} \
         Prefix every question's header with its loop ID. If nothing \
         is ambiguous, ask no questions.\n\n\
         Do not implement anything — this turn only clarifies. When you are \
         done (whether or not you asked anything), end your final message with \
         exactly this block. Put each question and answer under the loop it \
         applies to; use `(none)` for a loop with no questions:\n\n\
         ## Batch Pre-flight Answers\n\n{phase_template}\n"
    )
}

/// Parse the `## Pre-flight Answers` block [`build_interview_prompt`] asks
/// for out of a completed interview turn's final response text.
///
/// Looks for the **last** `## Pre-flight Answers` occurrence (same
/// last-one-wins rationale as `extract_verdict` — the turn's own reasoning
/// may quote the format while explaining it) and reads `- Q: … / A: …` pairs
/// from the lines that follow, stopping at the next heading or end of text.
/// A malformed or missing block yields an empty list rather than an error —
/// callers treat "no answers" identically to "nothing was ambiguous."
pub(crate) fn extract_interview_answers(text: &str) -> Vec<PinnedAnswer> {
    const MARKER: &str = "## Pre-flight Answers";
    let Some(idx) = text.rfind(MARKER) else {
        return Vec::new();
    };
    let body = &text[idx + MARKER.len()..];

    let mut answers = Vec::new();
    let mut pending_question: Option<String> = None;
    for line in body.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("- Q:") {
            pending_question = Some(rest.trim().to_string());
        } else if let Some(rest) = trimmed.strip_prefix("A:") {
            if let Some(question) = pending_question.take() {
                answers.push(PinnedAnswer {
                    question,
                    answer: rest.trim().to_string(),
                });
            }
        } else if trimmed.starts_with('#') {
            break;
        }
    }
    answers
}

/// Parse the per-phase answer blocks required by [`build_batch_interview_prompt`].
pub(crate) fn extract_batch_interview_answers(text: &str) -> HashMap<String, Vec<PinnedAnswer>> {
    const MARKER: &str = "## Batch Pre-flight Answers";
    let Some(idx) = text.rfind(MARKER) else {
        return HashMap::new();
    };

    let mut answers = HashMap::<String, Vec<PinnedAnswer>>::new();
    let mut phase_id: Option<String> = None;
    let mut pending_question: Option<String> = None;
    for line in text[idx + MARKER.len()..].lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("### Phase `") {
            phase_id = rest.strip_suffix('`').map(str::to_owned);
            pending_question = None;
        } else if let Some(rest) = trimmed.strip_prefix("- Q:") {
            pending_question = Some(rest.trim().to_string());
        } else if let Some(rest) = trimmed.strip_prefix("A:") {
            if let (Some(id), Some(question)) = (phase_id.as_ref(), pending_question.take()) {
                answers.entry(id.clone()).or_default().push(PinnedAnswer {
                    question,
                    answer: rest.trim().to_string(),
                });
            }
        } else if trimmed.starts_with("## ") {
            break;
        }
    }
    answers
}
