import assert from "node:assert/strict";
import { existsSync } from "node:fs";
import { registerHooks } from "node:module";
import { extname } from "node:path";
import { setImmediate } from "node:timers/promises";
import test from "node:test";

const source = new URL("../../src/", import.meta.url);
const snapshotModule = new URL("hooks/useRunSnapshot.ts", source);
const skip = existsSync(snapshotModule)
  ? false
  : "Requires store-perf/push-run-status-events (useRunSnapshot.ts is absent)";

let rendering;
let ipc;

// The module loader uses these exports in place of React and the Tauri transport.
export function useState(initial) {
  return rendering.state(initial);
}

export function useEffect(effect, dependencies) {
  rendering.effect(effect, dependencies);
}

export function invoke(command, args) {
  return ipc.invoke(command, args);
}

export function listen(topic, callback) {
  return ipc.listen(topic, callback);
}

export class Channel {}

async function loadRunHooks() {
  const mocks = new Set(["react", "@tauri-apps/api/core", "@tauri-apps/api/event"]);
  const loader = registerHooks({
    resolve(specifier, context, nextResolve) {
      if (context.parentURL?.startsWith(source.href)) {
        if (mocks.has(specifier)) return { url: import.meta.url, shortCircuit: true };
        if (specifier.startsWith(".") && !extname(specifier)) {
          return nextResolve(`${specifier}.ts`, context);
        }
      }
      return nextResolve(specifier, context);
    },
  });
  try {
    const { useRunSnapshot } = await import(snapshotModule.href);
    const { useRunStatus } = await import(new URL("hooks/useRunStatus.ts", source).href);
    const { getRunReport } = await import(new URL("lib/tauri.ts", source).href);
    return { useRunSnapshot, useRunStatus, getRunReport };
  } finally {
    loader.deregister();
  }
}

function mountHook() {
  let value = null;
  let previousDependencies;
  let pendingEffect;
  let cleanup;
  const host = {
    state() {
      return [value, (update) => {
        value = typeof update === "function" ? update(value) : update;
      }];
    },
    effect(effect, dependencies) {
      const unchanged = previousDependencies?.length === dependencies.length
        && previousDependencies.every((item, index) => Object.is(item, dependencies[index]));
      if (unchanged) return;
      previousDependencies = dependencies;
      pendingEffect = effect;
    },
  };
  return {
    render(hook) {
      rendering = host;
      let snapshot;
      try {
        snapshot = hook();
      } finally {
        rendering = undefined;
      }
      if (pendingEffect) {
        cleanup?.();
        cleanup = pendingEffect();
        pendingEffect = undefined;
      }
      return snapshot;
    },
    unmount() {
      cleanup?.();
      cleanup = undefined;
    },
  };
}

function deferred() {
  let resolve;
  const promise = new Promise((finish) => { resolve = finish; });
  return { promise, resolve };
}

const project = "/repo";
const worktree = "/repo-worktree";
const topic = "run-status-changed";

test("run queue status and morning report refresh for matching project events without polling", { skip }, async (t) => {
  const { useRunSnapshot, useRunStatus, getRunReport } = await loadRunHooks();
  t.mock.timers.enable({ apis: ["setInterval", "setTimeout"] });
  const queue = mountHook();
  const report = mountHook();
  t.after(() => {
    queue.unmount();
    report.unmount();
  });

  const listeners = new Set();
  const reads = [];
  let status = { active: true, plan: { id: "run-1" } };
  let morningReport = { completed: 0 };
  ipc = {
    async listen(eventName, callback) {
      assert.equal(eventName, topic);
      listeners.add(callback);
      return () => listeners.delete(callback);
    },
    async invoke(command, { path }) {
      assert.equal(path, worktree);
      if (command === "get_run_project_path") return project;
      assert.equal(listeners.size > 0, true, "subscribe before the first read");
      reads.push(command);
      if (command === "get_run_status") return status;
      assert.equal(command, "get_run_report");
      return morningReport;
    },
  };
  const emit = (project_path, kind) => {
    for (const listener of listeners) listener({ event: topic, payload: { project_path, kind } });
  };
  const renderQueue = () => queue.render(() => useRunStatus(worktree));
  const renderReport = () => report.render(() => useRunSnapshot(worktree, getRunReport, "run-1"));

  assert.equal(renderQueue(), null);
  assert.equal(renderReport(), null);
  await setImmediate();
  assert.deepEqual(renderQueue(), { path: worktree, status, failed: false });
  assert.deepEqual(renderReport(), { path: worktree, value: morningReport, failed: false });
  assert.deepEqual(reads, ["get_run_status", "get_run_report"]);

  emit("/other-repo", "run_plan");
  t.mock.timers.tick(15_000);
  await setImmediate();
  assert.equal(reads.length, 2);

  status = { ...status, active: false };
  morningReport = { completed: 1 };
  emit(project, "report");
  await setImmediate();
  assert.deepEqual(reads, ["get_run_status", "get_run_report", "get_run_status", "get_run_report"]);
  assert.deepEqual(renderQueue(), { path: worktree, status, failed: false });
  assert.deepEqual(renderReport(), { path: worktree, value: morningReport, failed: false });

  queue.unmount();
  report.unmount();
  assert.equal(listeners.size, 0);
  emit(project, "delivery");
  assert.equal(reads.length, 4);
});

test("run change bursts during a read result in one follow-up read", { skip }, async (t) => {
  const { useRunSnapshot } = await loadRunHooks();
  const hook = mountHook();
  t.after(() => hook.unmount());
  const firstRead = deferred();
  let callback;
  let reads = 0;
  ipc = {
    async invoke() { return project; },
    async listen(eventName, listener) {
      assert.equal(eventName, topic);
      callback = listener;
      // Events during setup are covered by the read after listener registration.
      callback({ event: topic, payload: { project_path: project, kind: "activity" } });
      return () => {};
    },
  };
  const read = () => ++reads === 1 ? firstRead.promise : Promise.resolve("latest");
  const render = () => hook.render(() => useRunSnapshot(project, read));

  render();
  await setImmediate();
  assert.equal(reads, 1);
  for (const kind of ["run_plan", "activity", "report"]) {
    callback({ event: topic, payload: { project_path: project, kind } });
  }
  assert.equal(reads, 1);

  firstRead.resolve("old");
  await setImmediate();
  assert.equal(reads, 2);
  assert.deepEqual(render(), { path: project, value: "latest", failed: false });
});

test("a listener that registers after unmount is removed without starting a read", { skip }, async () => {
  const { useRunSnapshot } = await loadRunHooks();
  const hook = mountHook();
  const registration = deferred();
  let callback;
  let stopped = 0;
  let reads = 0;
  ipc = {
    async invoke() { return project; },
    listen(eventName, listener) {
      assert.equal(eventName, topic);
      callback = listener;
      return registration.promise;
    },
  };
  const read = async () => { reads += 1; };

  hook.render(() => useRunSnapshot(project, read));
  await setImmediate();
  assert.equal(typeof callback, "function");
  hook.unmount();
  registration.resolve(() => { stopped += 1; });
  await setImmediate();
  callback({ event: topic, payload: { project_path: project, kind: "run_plan" } });
  assert.equal(stopped, 1);
  assert.equal(reads, 0);
});
