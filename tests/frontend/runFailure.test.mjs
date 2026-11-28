import assert from "node:assert/strict";
import test from "node:test";
import { getRunFailure } from "../../src/lib/runFailure.ts";

const failure = (reason, status = "failed") =>
  getRunFailure({ status, park_payload: reason });

test("distinguishes provider recovery from generic errors", () => {
  assert.equal(failure("Agent error: API Error: 529 [overloaded]").kind, "overload");
  assert.equal(failure("Agent error: overloaded").kind, "overload");
  assert.equal(failure("Agent error: HTTP 429 Too Many Requests").kind, "rate_limit");
  assert.equal(failure("Agent error: failed in test file on line 529").kind, "unknown");
  assert.equal(failure("API Error: 529", "running"), null);
});

test("preserves CLI sign-in hints only when supported by the diagnostic", () => {
  assert.deepEqual(failure("Agent error: Not logged in · Please run /login"), {
    kind: "auth", cliHint: "Open Claude Code and run /login.",
  });
  assert.deepEqual(failure("Agent error: Run codex login"), {
    kind: "auth", cliHint: "Run codex login in Terminal.",
  });
  assert.equal(failure("API Error: 401").kind, "auth");
});

test("routes run failures to their own recovery flow", () => {
  assert.equal(failure('failed: upstream phase "step" did not complete green (401 Unauthorized)').kind, "dependency");
  assert.equal(failure("interrupted by app restart: saved provider session did not survive", "parked").kind, "interrupted");
  assert.equal(failure("green verification passed, but no unattended draft PR URL was recorded", "parked").kind, "delivery");
  assert.equal(failure('__QUESTIONS__[{"question":"Continue?"}]__END__ more', "parked").kind, "question");
});
