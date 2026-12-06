import type { RunPhase } from "../types";
import { parseParkedQuestions } from "./nightRun.ts";

export type RunFailure =
  | { kind: "overload" | "rate_limit" | "interrupted" | "question" | "dependency" | "delivery" | "unknown" }
  | { kind: "auth"; cliHint?: string };

export function getRunFailure(phase: RunPhase): RunFailure | null {
  if (!["failed", "interrupted", "parked", "killed"].includes(phase.status)) return null;

  const reason = phase.park_payload ?? "";
  const lower = reason.trim().toLowerCase().replace(/^agent error:\s*/, "");
  if (parseParkedQuestions(reason).questions) return { kind: "question" };
  if (/^(?:failed: upstream phase|blocked: depends on parked phase)/.test(lower)) {
    return { kind: "dependency" };
  }
  if (phase.status === "interrupted" || /^(?:interrupted by app restart|run cancelled|cancelled by user)/.test(lower)) {
    return { kind: "interrupted" };
  }
  if (/^(?:delivery gate blocked|green verification passed)/.test(lower)) {
    return { kind: "delivery" };
  }

  // Keep provider inference narrower than free-text diagnostics from tools.
  if (phase.status !== "failed") return { kind: "unknown" };
  if (/\b(?:not logged in|unauthenticated|unauthorized|authentication required|authentication failed|invalid (?:api key|(?:access |auth )?token)|expired (?:access |auth )?token|token (?:is |has )?expired|login required|sign[ -]in required)\b|\b(?:api error|http|status(?: code)?)\s*[:=]?\s*401\b|\b(?:codex login|run \/login)\b/.test(lower)) {
    const cliHint = lower.includes("codex login")
      ? "Run codex login in Terminal."
      : lower.includes("/login")
        ? "Open Claude Code and run /login."
        : undefined;
    return { kind: "auth", cliHint };
  }
  if (/\b(?:api error|http|status(?: code)?)\s*[:=]?\s*529\b/.test(lower)
    || /\b(?:overloaded_error|overloadederror|(?:provider|gateway|server|service|model|api) (?:is |was |may be |temporarily )*overloaded)\b/.test(lower)
    || /^(?:529\b|overloaded(?:[.!]|$))/.test(lower)) {
    return { kind: "overload" };
  }
  if (/\b(?:rate limit(?:ed| exceeded)?|rate_limit_exceeded|too many requests)\b|\b(?:api error|http|status(?: code)?)\s*[:=]?\s*429\b/.test(lower)) {
    return { kind: "rate_limit" };
  }
  return { kind: "unknown" };
}
