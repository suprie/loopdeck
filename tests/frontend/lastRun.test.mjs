import test from "node:test";
import assert from "node:assert/strict";
import { canResumeRun, matchesRunDelivery, phaseLocation } from "../../src/lib/lastRun.ts";

const shared = { worktree_branch: "run/shared", worktree_path: "/shared" };
const first = { execution_id: "first", worktree_branch: "run/first" };
const second = { execution_id: "second", worktree_path: "/second" };
const legacy = { execution_id: "legacy" };
const plan = { environment: shared, phases: [first, second, legacy] };

test("display the phase checkout as recorded, including partial and legacy locations", () => {
  assert.equal(phaseLocation(plan, first).worktree_path, undefined);
  assert.equal(phaseLocation(plan, second).worktree_path, "/second");
  assert.equal(phaseLocation(plan, legacy), shared);
});

test("offer delivery retry only for the same phase and recorded checkout", () => {
  const retry = { execution_ids: ["second"], branch: "run/first", worktree: "/unrelated" };
  assert.equal(matchesRunDelivery(plan, retry), false);
  assert.equal(matchesRunDelivery(plan, { ...retry, worktree: "/second" }), true);
  assert.equal(matchesRunDelivery(plan, { ...retry, execution_ids: ["first"] }), true);
  assert.equal(matchesRunDelivery(plan, { ...retry, execution_ids: ["legacy"], branch: "run/shared" }), true);
});

test("Resume requires a saved session, an idle run, and completed pre-flight", () => {
  const phase = { status: "queued", interview_status: "skipped" };
  const recovered = { ...phase, resume_session_id: "codex:saved-session" };
  const status = phases => ({ plan: { phases }, active: false });
  assert.equal(canResumeRun(status([phase])), false);
  assert.equal(canResumeRun(status([recovered])), true);
  assert.equal(canResumeRun({ ...status([recovered]), active: true }), false);
  assert.equal(canResumeRun(status([{ ...recovered, status: "parked" }])), false);
  assert.equal(canResumeRun(status([recovered, { status: "waiting", interview_status: "pending" }])), false);
});
