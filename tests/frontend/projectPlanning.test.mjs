import assert from "node:assert/strict";
import test from "node:test";
import { boardColumns, canMoveBoardCard, projectPlanning, taskColumn, taskPlacementFor } from "../../src/lib/projectPlanning.ts";

const loop = (id, checked = false) => ({ id, title: id, checked, done_in_history: false });
const phase = (name, ...loops) => ({ name, loops });
const prd = (slug, phases, order) => ({ slug, status: "accepted", phases, order });
const epic = (...prds) => ({ slug: "epic", status: "proposed", milestone: "1.0.0", prds });
const plan = (phases, active = false) => ({ plan: { phases }, active });
const runPhase = (id, status, extra) => ({ execution_id: id, status, ...extra });
const progress = (loops = {}, unmatched = [], active_loop_id = null) => ({ loops, unmatched, active_loop_id });
const execution = (state, extra) => ({ execution: state, complete: state === "completed", ...extra });
const delivered = (delivery, extra) => execution("completed", { delivery, complete: delivery === "shipped", ...extra });

function board(prds, overrides = {}) {
  return projectPlanning({
    epics: [epic(...prds)],
    progress: progress(),
    shortlist: [],
    run: null,
    recommendationsReady: true,
    ...overrides,
  });
}

test("use the user's shortlist order and focus the first phase with unfinished work", () => {
  const finish = phase("Finish", loop("two/open"));
  const first = prd("one", [phase("First", loop("one/open"))], 1);
  const second = prd("two", [phase("Started", loop("two/closed", true)), finish], 2);
  const { lanes, recommendation } = board([second, first], { shortlist: ["epic/two", "epic/one"] });
  assert.deepEqual(lanes[0].cards.map(card => card.id), ["epic/one", "epic/two"]);
  assert.equal(recommendation.kind, "next");
  assert.equal(recommendation.card.id, "epic/two");
  assert.equal(recommendation.card.nextPhase, finish);
});

test("never offer running, queued, or waiting work as a fresh recommendation", () => {
  const item = prd("one", [phase("First", loop("one/open"))]);
  for (const status of ["running", "queued", "waiting"]) {
    const { lanes, recommendation } = board([item], {
      shortlist: ["epic/one"],
      run: plan([runPhase("one/open", status)], status === "running"),
    });
    assert.equal(lanes[0].cards[0].column, "active", status);
    assert.notEqual(recommendation.kind, "next", status);
  }
});

test("running work takes precedence over a review on another phase of the same PRD", () => {
  const item = prd("one", [phase("Building", loop("one/running")), phase("Review", loop("one/delivered"))]);
  const { lanes, recommendation } = board([item], {
    run: plan([runPhase("one/running", "running"), runPhase("one/delivered", "delivered")], true),
  });
  assert.equal(lanes[0].cards[0].column, "active");
  assert.equal(lanes[0].cards[0].activity, "Loop running");
  assert.equal(recommendation.review.kind, "link");
});

test("show delivered and stopped phases as review with the matching checklist phase open", () => {
  const needsReview = phase("Verification", loop("one/review"));
  const item = prd("one", [phase("Other work", loop("one/other")), needsReview]);
  for (const status of ["delivered", "killed", "parked", "failed", "interrupted"]) {
    const { lanes, recommendation } = board([item], {
      shortlist: ["epic/one"],
      run: plan([runPhase("one/review", status)]),
    });
    assert.equal(lanes[0].cards[0].column, "attention", status);
    assert.equal(recommendation.kind, "review", status);
    assert.equal(recommendation.review.kind, status === "delivered" ? "link" : "recovery", status);
    assert.equal(recommendation.review.phase, needsReview, status);
  }
});

test("offer link delivery when the original checklist item no longer exists", () => {
  const { recommendation } = board([], { run: plan([runPhase("deleted/item", "delivered")]) });
  assert.equal(recommendation.kind, "review");
  assert.equal(recommendation.review.kind, "link");
  assert.equal(recommendation.card, undefined);
});

test("use the saved-session gate to distinguish resume from recovery review", () => {
  const item = prd("one", [phase("First", loop("one/open"))]);
  const recovered = runPhase("one/open", "queued", { resume_session_id: "codex:session", interview_status: "skipped" });
  const waiting = runPhase("other/item", "waiting", { interview_status: "pending" });
  assert.equal(board([item], { run: plan([recovered]) }).recommendation.review.kind, "resume");
  assert.equal(board([item], { run: plan([recovered, waiting]) }).recommendation.review.kind, "recovery");
  assert.equal(board([item], { run: plan([recovered], true) }).lanes[0].cards[0].column, "active");
});

test("direct the user to resolve an active loop before resuming a saved run", () => {
  const item = prd("one", [phase("First", loop("one/open"))]);
  const another = prd("two", [phase("Current", loop("two/current"))]);
  const recovered = runPhase("one/open", "queued", { resume_session_id: "codex:session", interview_status: "skipped" });
  const run = plan([recovered]);

  const matched = progress({ "two/current": execution("in_progress") });
  const unmatched = progress({}, [{ id: "removed/current", title: "Active manual loop", execution: "in_progress" }]);
  const retryOfCompletedLoop = progress({ "one/open": execution("completed") }, [], "one/open");
  for (const snapshot of [matched, unmatched, retryOfCompletedLoop]) {
    const { recommendation } = board([item, another], { run, progress: snapshot });
    assert.equal(recommendation.kind, "review");
    assert.equal(recommendation.review.kind, "active-loop");
    assert.equal(recommendation.review.reason, "Complete or abandon the active loop before resuming the saved run");
  }

  const queued = progress({ "two/current": execution("queued") });
  assert.equal(board([item, another], { run, progress: queued }).recommendation.review.kind, "resume");
  const retry = progress({ "two/current": execution("completed") }, [], "two/current");
  assert.equal(board([item, another], { run, progress: retry }).lanes[0].cards[1].activity, "Loop running");
});

test("a stopped inactive plan does not mask structured activity or completion for the same loop", () => {
  const item = prd("one", [phase("First", loop("one/old", true), loop("one/open"))]);
  const run = plan([runPhase("one/old", "killed")]);
  const shortlist = ["epic/one"];
  for (const state of ["queued", "in_progress"]) {
    const { lanes, recommendation } = board([item], { run, shortlist, progress: progress({ "one/old": execution(state) }) });
    assert.equal(lanes[0].cards[0].column, "active", state);
    assert.notEqual(recommendation.kind, "next", state);
  }
  const { recommendation } = board([item], { run, shortlist, progress: progress({ "one/old": execution("completed") }) });
  assert.equal(recommendation.kind, "next");
});

test("suppress recommendations while a source is unavailable and preserve the checklist count", () => {
  const item = prd("one", [phase("First", loop("one/closed", true), loop("one/open"))]);
  const saved = progress({ "one/closed": execution("completed") });
  for (const run of [undefined, plan([runPhase("one/open", "failed")])]) {
    const { lanes, recommendation } = board([item], {
      progress: saved, run, shortlist: ["epic/one"], recommendationsReady: false,
    });
    assert.equal(recommendation, null);
    assert.equal(lanes[0].cards[0].completed, 1);
  }
});

test("guide users to pick a priority when there is no eligible shortlist or review", () => {
  const item = prd("one", [phase("First", loop("one/open"))]);
  assert.equal(board([item]).recommendation.kind, "priority");
});

test("honor authored completion after a successful empty progress snapshot", () => {
  const item = prd("one", [phase("First", loop("one/closed", true), loop("one/open"))]);
  const { recommendation } = board([item], { shortlist: ["epic/one"] });
  assert.equal(recommendation.kind, "next");
  assert.equal(recommendation.card.completed, 1);
});

test("local completion finishes a PRD without a checked box or an edited status", () => {
  const item = prd("one", [phase("Finish", loop("one/a"), loop("one/b"))]);
  const [card] = board([item], {
    progress: progress({ "one/a": execution("completed"), "one/b": delivered("shipped") }),
  }).lanes[0].cards;
  assert.equal(card.completed, 2);
  assert.equal(card.column, "done");
  assert.equal(card.review, undefined);
  assert.equal(card.nextPhase, undefined);
  for (const column of ["backlog", "review", "done"]) assert.equal(canMoveBoardCard(card, column), false, column);
});

test("clearing a mark on completed work reopens its phase without making it queueable", () => {
  const open = phase("Finish", { ...loop("one/closed"), done_in_history: true });
  const [card] = board([prd("one", [open])], {
    progress: progress({ "one/closed": execution("completed", { complete: false }) }),
  }).lanes[0].cards;
  assert.equal(card.completed, 0);
  assert.equal(card.nextPhase, open);
  assert.equal(canMoveBoardCard(card, "done"), false);
  assert.equal(card.queueable(open.loops[0]), false);
});

test("open pull requests wait in review instead of looking stalled or done", () => {
  const review = phase("Build", loop("one/pr"));
  const next = phase("Verify", loop("one/todo"));
  const snapshot = progress({ "one/pr": delivered("in_review") });
  const cardFor = (phases, overrides) => board([prd("one", phases)], { progress: snapshot, ...overrides }).lanes[0].cards[0];

  const waiting = cardFor([review], { run: plan([runPhase("one/pr", "completed")]) });
  assert.deepEqual([waiting.column, waiting.completed, waiting.inReview], ["review", 0, 1]);
  assert.equal(waiting.review, undefined);
  assert.equal(waiting.queueable(review.loops[0]), false);
  for (const column of ["backlog", "shortlist", "done"]) assert.equal(canMoveBoardCard(waiting, column), false, column);

  const partial = cardFor([review, next]);
  assert.equal(partial.column, "review");
  assert.equal(partial.nextPhase, next);
  assert.equal(canMoveBoardCard(partial, "shortlist"), true);
  assert.equal(canMoveBoardCard(partial, "backlog"), false);

  const { recommendation } = board([prd("one", [review, next])], { progress: snapshot, shortlist: ["epic/one"] });
  assert.equal(recommendation.kind, "next");
  assert.equal(recommendation.card.nextPhase, next);
});

test("pull requests opened elsewhere move loops this computer never ran", () => {
  const work = phase("Build", loop("one/pr"));
  const cardFor = (delivery, run = null) => board([prd("one", [work])], {
    run, progress: progress({ "one/pr": { execution: "planned", delivery, complete: delivery === "shipped" } }),
  }).lanes[0].cards[0];
  assert.deepEqual(["in_review", "shipped", "closed"].map(delivery => cardFor(delivery).column), ["review", "done", "attention"]);
  assert.deepEqual(["in_review", "shipped", "closed"].map(delivery => cardFor(delivery).queueable(work.loops[0])), [false, false, true]);
  assert.equal(cardFor("in_review", plan([runPhase("one/pr", "blocked")])).review, undefined);
});

test("a closed pull request needs attention and can run again", () => {
  const work = phase("Build", loop("one/pr"));
  for (const run of [null, plan([runPhase("one/pr", "completed")])]) {
    const [card] = board([prd("one", [work])], { run, progress: progress({ "one/pr": delivered("closed") }) }).lanes[0].cards;
    assert.equal(card.column, "attention");
    assert.equal(card.review.kind, "closed");
    assert.equal(card.queueable(work.loops[0]), true);
  }
});

test("limits the run picker to available, identifiable checklist work", () => {
  const remaining = phase("Build", loop("one/ready"), loop("one/checked", true),
    loop("one/done"), loop("one/queued"), loop("one/delivered"), loop("one/active"), loop(undefined));
  const { lanes } = board([prd("one", [remaining])], {
    progress: progress({ "one/done": execution("completed") }, [], "one/active"),
    run: plan([runPhase("one/queued", "queued"), runPhase("one/delivered", "delivered")]),
  });

  assert.deepEqual(remaining.loops.filter(lanes[0].cards[0].queueable).map(item => item.id), ["one/ready"]);
});

const taskView = (status, { placement = "backlog", question = null } = {}) => ({
  task: { placement, attempts: status ? [{ status }] : [] },
  question,
});

test("task columns follow the agent once a task has started", () => {
  assert.equal(taskColumn(taskView(null, { placement: "shortlist" })), "shortlist");
  assert.equal(taskColumn(taskView("running")), "active");
  assert.equal(taskColumn(taskView("running", { question: {} })), "attention");
  assert.equal(taskColumn(taskView("ready")), "review");
  for (const status of ["stopped", "checks_need_attention", "no_changes"]) {
    assert.equal(taskColumn(taskView(status)), "attention");
  }
  assert.equal(taskColumn(taskView("ready", { placement: "done" })), "done");
});

test("task moves are limited to places the user controls", () => {
  const targets = view => boardColumns.flatMap(({ id }) => taskPlacementFor(view, id) ? [[id, taskPlacementFor(view, id)]] : []);
  assert.deepEqual(targets(taskView(null)), [["shortlist", "shortlist"], ["active", "in_progress"], ["done", "done"]]);
  assert.deepEqual(targets(taskView("running")), []);
  assert.deepEqual(targets(taskView("ready")), [["done", "done"]]);
  assert.deepEqual(targets(taskView("stopped", { placement: "done" })), [["attention", "backlog"]]);
});

test("open work without an ID needs one before it can run", () => {
  const legacy = { title: "Legacy", checked: false, done_in_history: false };
  const card = (status = "accepted") => board([{ ...prd("one", [phase("Build", legacy)]), status }]).lanes[0].cards[0];
  assert.equal(card().queueable(legacy), false);
  assert.equal(card().needsId(legacy), true);
  assert.equal(card().needsId({ ...legacy, checked: true }), false);
  assert.equal(card().needsId(loop("one/open")), false);
  assert.equal(card("completed").needsId(legacy), false);
});
