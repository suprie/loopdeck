import assert from "node:assert/strict";
import test from "node:test";
import { mergeTask } from "../../src/lib/taskState.ts";

const update = (status, subject = "") => ({ id: "1", subject, status });

test("an edit without a status keeps the task's current status", () => {
  for (const status of ["created", "pending", "in_progress", "completed"]) {
    const tasks = mergeTask({ 1: update(status, "Old") }, update("updated", "New"));
    assert.deepEqual(tasks, { 1: update(status, "New") });
  }
});

test("an edit to a task not seen before shows as updated", () => {
  assert.deepEqual(mergeTask({}, update("updated")), { 1: update("updated") });
});

test("status changes replace the status and keep the subject", () => {
  const before = { 1: update("in_progress", "Ship it") };
  assert.deepEqual(mergeTask(before, update("completed")), { 1: update("completed", "Ship it") });
  assert.deepEqual(mergeTask(before, update("unknown")), { 1: update("unknown", "Ship it") });
  assert.deepEqual(before, { 1: update("in_progress", "Ship it") });
});

test("deleted tasks are removed", () => {
  assert.deepEqual(mergeTask({ 1: update("completed") }, update("deleted")), {});
});
