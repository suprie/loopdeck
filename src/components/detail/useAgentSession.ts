import { useCallback, useEffect, useRef, useState } from "react";
import type {
  ApprovalDecision,
  AskUserQuestionAnswers,
  Attachment,
  ConversationSummary,
  ConversationTurn,
  PlanApprovalDecision,
} from "../../types";
import * as api from "../../lib/tauri";
import { useAppStore } from "../../store/appStore";
import { usePendingInteractions } from "../../store/pendingInteractions";
import { useStreamingState } from "../../store/streamingState";
import { buildAllowRule } from "./chatUtils";
import { describeError, useAgentStreamingTurn } from "./useAgentStreamingTurn";

export function useAgentSession(projectPath: string) {
  const [turns, setTurns] = useState<ConversationTurn[]>([]);
  const [loading, setLoading] = useState(true);

  const [conversations, setConversations] = useState<ConversationSummary[]>([]);
  const [selectedId, setSelectedId] = useState<string>("active");

  const {
    busy,
    busyRef,
    error,
    pendingUserText,
    retrying,
    streamingBlocks,
    streamingResult,
    runStreamingTurn,
    setBusy,
    setError,
  } = useAgentStreamingTurn(projectPath);

  const [focusNonce, setFocusNonce] = useState(0);

  // Pending cards must survive navigation while the backend waits for an answer.
  const pendingQuestion = usePendingInteractions((s) => s.questions[projectPath] ?? null);
  const pendingPermission = usePendingInteractions((s) => s.permissions[projectPath] ?? null);
  const pendingPlan = usePendingInteractions((s) => s.plans[projectPath] ?? null);
  const setPendingQuestion = usePendingInteractions((s) => s.setQuestion);
  const clearPendingQuestion = usePendingInteractions((s) => s.clearQuestion);
  const setPendingPermission = usePendingInteractions((s) => s.setPermission);
  const clearPendingPermission = usePendingInteractions((s) => s.clearPermission);
  const setPendingPlan = usePendingInteractions((s) => s.setPlan);
  const clearPendingPlan = usePendingInteractions((s) => s.clearPlan);

  // Plan mode applies to the next message only.
  const [planMode, setPlanMode] = useState(false);

  // Only the Claude harness supports plan mode. Keep it hidden until confirmed.
  const [harness, setHarness] = useState<"claude" | "codex" | null>(null);
  useEffect(() => {
    let cancelled = false;
    api
      .getAgentConfig()
      .then((cfg) => {
        if (!cancelled) setHarness(cfg?.harness ?? "claude");
      })
      .catch(() => {
        if (!cancelled) setHarness(null);
      });
    return () => {
      cancelled = true;
    };
  }, []);
  const planModeUsable = harness === "claude";

  // ── pendingAgentStart — auto-fire Start when landed from dashboard CTA ──
  const pendingAgentStart = useAppStore((s) => s.pendingAgentStart);
  const setPendingAgentStart = useAppStore((s) => s.setPendingAgentStart);

  // Track whether the component is mounted so channel events arriving after
  // unmount (user navigated away mid-turn) don't set state.
  const mountedRef = useRef(true);
  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  // Read the current selection before promoting an archive on send.
  const selectedIdRef = useRef(selectedId);
  useEffect(() => {
    selectedIdRef.current = selectedId;
  }, [selectedId]);

  // Hide live stream data while an archive is selected.
  const isActiveView = selectedId === "active";

  const loadConversation = useCallback(
    async (id: string) => {
      try {
        const data = await api.agentGetConversationById(projectPath, id);
        if (mountedRef.current) {
          setTurns(data);
          setError(null);
        }
      } catch (err) {
        if (mountedRef.current) {
          setError(describeError(err));
        }
      }
    },
    [projectPath],
  );

  /** Refresh the on-disk history list (active + archives). */
  const refreshConversations = useCallback(async () => {
    try {
      const list = await api.agentListConversations(projectPath);
      if (mountedRef.current) setConversations(list);
    } catch {
      // Non-fatal — the list is a convenience; the panel still works without it.
    }
  }, [projectPath]);

  /**
   * Reload the active conversation's turns + the history list.
   *
   * Called after a turn completes (the canonical record replaces the streaming
   * bubble) and after reset. Always targets `"active"` regardless of the
   * currently selected view — a completed/ reset turn only affects the live
   * transcript, so that's what we refresh.
   */
  const reload = useCallback(async () => {
    await Promise.all([loadConversation("active"), refreshConversations()]);
  }, [loadConversation, refreshConversations]);

  // Load transcript + history on mount / project change.
  useEffect(() => {
    let cancelled = false;
    let pollTimer: ReturnType<typeof setTimeout> | null = null;
    async function load() {
      setLoading(true);
      setSelectedId("active");
      // Reconcile `busy` with any pending interaction in the navigation-stable
      // store: if a prior mount left the agent parked on an approval/question,
      // the backend turn is still in flight, so we must enter the busy state to
      // block a new Start from racing it. Without this, returning to the Agent
      // tab after navigating away mid-approval would show the card but enable
      // Start (which the backend would reject with "agent is busy" anyway —
      // this just makes the UI honest about it up front).
      const pending = usePendingInteractions.getState();
      const hasPendingParking =
        !!pending.permissions[projectPath] ||
        !!pending.questions[projectPath] ||
        !!pending.plans[projectPath];
      if (hasPendingParking) {
        setBusy(true);
        busyRef.current = true;
      }
      try {
        const [turnData, convList] = await Promise.all([
          api.agentGetConversationById(projectPath, "active"),
          api.agentListConversations(projectPath),
        ]);
        if (!cancelled) {
          setTurns(turnData);
          setConversations(convList);
          setError(null);
        }
      } catch (err) {
        if (!cancelled) {
          setError(describeError(err));
        }
      } finally {
        if (!cancelled) setLoading(false);
      }

      // Reconcile parked prompts (manual approval / AskUserQuestion). The
      // backend stores the parking payload in AppState.pending_* alongside
      // the oneshot sender (not just as a ClaudeEvent on the streaming
      // channel), so we can re-materialize the cards here even when the
      // previous mount's channel subscriber is gone. Only seed the store
      // when it doesn't already hold the entry — the channel-event path
      // remains the source of truth when it's working.
      if (!cancelled) {
        try {
          const pendingStore = usePendingInteractions.getState();
          const [perm, q, plan] = await Promise.all([
            api.agentPendingPermission(projectPath),
            api.agentPendingQuestion(projectPath),
            api.agentPendingPlan(projectPath),
          ]);
          if (perm && !pendingStore.permissions[projectPath]) {
            setPendingPermission(projectPath, {
              requestId: perm.requestId,
              toolName: perm.toolName,
              input: perm.input,
            });
          } else if (
            !perm && pendingStore.permissions[projectPath] && !pendingStore.permissions[projectPath].controlPath
          ) {
            // Backend says nothing pending but the store does — clear the
            // stale entry (turn ended while the user was away).
            clearPendingPermission(projectPath);
          }
          if (q && !pendingStore.questions[projectPath]) {
            setPendingQuestion(projectPath, {
              requestId: q.requestId,
              questions: q.questions,
            });
          } else if (
            !q && pendingStore.questions[projectPath] && !pendingStore.questions[projectPath].controlPath
          ) {
            clearPendingQuestion(projectPath);
          }
          // Unlike the permission/question checks above, also refresh when
          // the backend's pending request_id has moved on — the model can
          // revise and re-call ExitPlanMode mid-turn, so a stored plan A
          // whose request_id no longer matches the backend's snapshot is
          // stale, not merely "already seeded". Without this, a missed
          // `plan_approval` channel event would leave the superseded plan A
          // on screen while the backend is actually parked on plan B.
          const storedPlan = pendingStore.plans[projectPath];
          if (plan && (!storedPlan || storedPlan.requestId !== plan.requestId)) {
            setPendingPlan(projectPath, {
              requestId: plan.requestId,
              plan: plan.plan,
            });
          } else if (!plan && storedPlan) {
            clearPendingPlan(projectPath);
          }
        } catch {
          // Best-effort reconciliation — don't fail the mount on a probe error.
        }
      }

      if (cancelled) return;
      let busy = false;
      try {
        busy = await api.agentIsBusy(projectPath);
      } catch {
        // If the probe fails, assume idle — don't block the UI.
      }
      if (!busy || cancelled) return;

      // Snapshot the turn count we just loaded; the assistant turn lands as a
      // new entry once the backend finishes writing active.jsonl. We use this
      // to detect "the in-flight turn just landed" as the polling stop signal.
      let lastTurnCount = 0;
      try {
        lastTurnCount = (
          await api.agentGetConversationById(projectPath, "active")
        ).length;
      } catch {
        // ignore — we'll fall back to time-based polling
      }

      if (!mountedRef.current || cancelled) return;
      setBusy(true);
      busyRef.current = true;

      const poll = async () => {
        if (cancelled || !mountedRef.current) return;
        try {
          const [stillBusy, freshTurns] = await Promise.all([
            api.agentIsBusy(projectPath).catch(() => false),
            api.agentGetConversationById(projectPath, "active").catch(() => null),
          ]);
          if (cancelled || !mountedRef.current) return;

          // Turn landed (assistant turn appeared in the transcript) or the
          // backend reports idle. Either way, swap in the canonical record and
          // drop busy. Also refresh the history list so a fresh archive (if the
          // turn triggered a reset) shows up.
          const landed = freshTurns !== null && freshTurns.length > lastTurnCount;
          if (landed || !stillBusy) {
            if (freshTurns) setTurns(freshTurns);
            try {
              const convList = await api.agentListConversations(projectPath);
              if (!cancelled && mountedRef.current) setConversations(convList);
            } catch {
              // non-fatal
            }
            setBusy(false);
            busyRef.current = false;
            return;
          }
          // Still in flight — keep the transcript fresh and poll again.
          if (freshTurns) setTurns(freshTurns);
          lastTurnCount = freshTurns?.length ?? lastTurnCount;
          pollTimer = setTimeout(poll, 1500);
        } catch {
          // Network/IPC hiccup — retry rather than tear down.
          pollTimer = setTimeout(poll, 2000);
        }
      };
      pollTimer = setTimeout(poll, 1500);
    }
    load();
    return () => {
      cancelled = true;
      if (pollTimer) clearTimeout(pollTimer);
    };
  }, [projectPath]);

  useEffect(() => {
    if (pendingAgentStart && pendingAgentStart === projectPath) {
      setPendingAgentStart(null);
      void runStartLoop();
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [pendingAgentStart, projectPath]);

  /** Start the next development loop (streaming). */
  async function runStartLoop() {
    // Start always begins a FRESH conversation server-side: `spawn_fresh`
    // archives the current `active.jsonl` (it becomes history) and spawns a
    // new claude process without `--resume`. So the on-disk `active` transcript
    // is now empty — we must reload from it unconditionally, even when already
    // viewing `"active"`. The old code only reloaded when switching from an
    // archive view, which left the previous loop's turns rendered while the
    // new loop prompt streamed in on top of them.
    setSelectedId("active");
    const data = await api.agentGetConversationById(projectPath, "active");
    if (mountedRef.current) setTurns(data);
    await runStreamingTurn(reload);
  }

  /**
   * Send a free-form follow-up message (streaming).
   *
   * If the user is viewing the active conversation, this is a normal send. If
   * they're viewing an ARCHIVE, we first promote it to active (the current
   * active is archived aside, preserving it as history) and switch the view to
   * it — so the follow-up appends to that conversation and the agent resumes
   * its context. Browsing is free; promotion is lazy and happens only on send.
   */
  async function runSendMessage(prompt: string, attachments: Attachment[] = []) {
    // An image with no accompanying text is a valid message, so an empty
    // prompt only bails when there is nothing attached either.
    if (!prompt.trim() && attachments.length === 0) return;
    // Synchronous busy guard — same race `runStreamingTurn` closes. React's
    // `busy` state is stale within the render cycle, so a rapid double-send
    // (double-click, double Enter before re-render) would pass a `!busy` check
    // twice. Both calls would then append an optimistic user turn before
    // `runStreamingTurn`'s `busyRef` lock blocked the second *stream* — leaving
    // the user's message inserted twice. Checking `busyRef` here closes that at
    // the source: the second call bails before mutating anything.
    if (busyRef.current) return;
    const text = prompt.trim();

    // Promote-on-send: viewing an archive → make it active before sending.
    if (selectedIdRef.current !== "active") {
      const viewedId = selectedIdRef.current;
      try {
        await api.agentPromoteToActive(projectPath, viewedId);
        // The promoted conversation IS the new active; switch view + reload
        // turns from active so the streaming bubble appends to the right place.
        setSelectedId("active");
        const data = await api.agentGetConversationById(projectPath, "active");
        if (mountedRef.current) setTurns(data);
        await refreshConversations();
      } catch (err) {
        if (mountedRef.current) setError(describeError(err));
        return;
      }
    }

    // Surface the user's message as an EPHEMERAL bubble via the streaming
    // store (pendingUserText), NOT by appending to `turns`. The old approach —
    // an optimistic `setTurns` append — raced with the canonical transcript
    // reload: under React's async batching the optimistic append could flush
    // AFTER the `setTurns(data)` replace, re-appending a second copy of the
    // message and rendering it twice. Carrying the in-flight text here, outside
    // `turns`, means `turns` only ever holds canonical disk records — a
    // duplicate is structurally impossible. Chat renders `pendingUserText` as a
    // user bubble above the streaming bubble; the canonical user turn lands in
    // `turns` after reload and this field clears in the same cleanup pass.
    useStreamingState.getState().patch(projectPath, { pendingUserText: text });

    // Snapshot + reset the toggle before the `await` below — a one-shot
    // compose-time choice, not a standing mode. Resetting eagerly (rather
    // than after the turn completes) means the composer honestly reflects
    // "plan mode is off again" the instant the message is sent, matching
    // Claude Code's own shift-tab behavior. Gated on `planModeUsable` so a
    // harness switch to Codex landing between "toggle on" and "send" can't
    // request a plan-mode turn the active harness can't honor.
    const usePlanMode = planMode && planModeUsable;
    setPlanMode(false);

    await runStreamingTurn(reload, text, usePlanMode, attachments);
  }

  /**
   * Answer a pending AskUserQuestion. Delivers the user's answers to the
   * backend's parked read loop; the turn then resumes with the chosen answers.
   * Keeps `busy=true` — the turn isn't done until the terminal `result` event
   * fires. Clears the question card on success; surfaces an error if the
   * backend has no pending question (turn ended/timed out).
   */
  async function handleAnswerQuestion(answers: AskUserQuestionAnswers) {
    if (!pendingQuestion) return;
    const requestId = pendingQuestion.requestId;
    try {
      await api.agentAnswerQuestion(pendingQuestion.controlPath ?? projectPath, requestId, answers);
    } catch (err) {
      if (mountedRef.current) setError(describeError(err));
      return;
    }
    const current = usePendingInteractions.getState().questions[projectPath];
    if (current?.requestId === requestId && current.controlPath === pendingQuestion.controlPath) {
      clearPendingQuestion(projectPath);
    }
  }

  /**
   * Resolve a pending manual approval (Allow / Deny). Delivers the verdict to
   * the backend's parked read loop; the turn resumes (allow) or recovers
   * (deny). Keeps `busy=true` — the resolved permission_request event (or the
   * terminal `result`) clears the streaming bubble. Clears the card on
   * success; surfaces an error if the backend has no pending approval.
   */
  async function handleAnswerPermission(decision: ApprovalDecision) {
    if (!pendingPermission) return;
    const requestId = pendingPermission.requestId;
    try {
      await api.agentAnswerPermission(pendingPermission.controlPath ?? projectPath, requestId, decision);
    } catch (err) {
      if (mountedRef.current) {
        setError(describeError(err));
      }
    }
  }

  /**
   * Resolve a pending plan approval (Approve / Reject). Delivers the verdict
   * to the backend's parked read loop; on approve the agent starts
   * executing, on reject it revises the plan and calls `ExitPlanMode` again.
   * Mirrors `handleAnswerPermission`: keeps the card up until the resolved
   * `plan_approval` event arrives, so the pending marker's ✓/✗ transition
   * matches the same flow as auto-decided tools.
   */
  async function handleAnswerPlan(decision: PlanApprovalDecision) {
    if (!pendingPlan) return;
    const requestId = pendingPlan.requestId;
    try {
      await api.agentAnswerPlan(pendingPlan.controlPath ?? projectPath, requestId, decision);
    } catch (err) {
      if (mountedRef.current) {
        setError(describeError(err));
      }
    }
  }

  /**
   * "Always allow": resolve the current approval as an Allow, AND persist a
   * permission rule so future calls of the same tool/command short-circuit via
   * Claude Code's own allow-list. The rule is written to
   * `.claude/settings.local.json` and takes effect on the next spawned session;
   * the current approval is resolved immediately so the parked turn resumes.
   *
   * The two operations (resolve-now + remember-for-later) are intentionally
   * independent: a rule-write failure doesn't block the approval, and an
   * approval-delivery failure still surfaces — but the rule may have written.
   * Either failure is shown in the banner without wedging the turn.
   */
  async function handleAlwaysAllow(toolName: string, input: string) {
    if (!pendingPermission) return;
    const requestId = pendingPermission.requestId;
    const rule = buildAllowRule(toolName, input);

    // Resolve the current approval first — unblocks the parked turn.
    try {
      await api.agentAnswerPermission(pendingPermission.controlPath ?? projectPath, requestId, { allow: true });
    } catch (err) {
      if (mountedRef.current) {
        setError(describeError(err));
        clearPendingPermission(projectPath);
      }
      return; // No point writing a rule if the approval itself failed to land.
    }

    // Best-effort rule write — surfaces a banner on failure but doesn't undo
    // the approval. Most failures here (disk full, permissions) leave the
    // turn running normally; the user just won't get auto-allow next time.
    try {
      await api.agentAddAllowRule(projectPath, rule);
    } catch (err) {
      if (mountedRef.current) {
        setError(
          `Allowed this call, but couldn't save the "always allow" rule: ${describeError(err)}`,
        );
      }
    }
  }

  /**
   * Reset: drop the live process and archive the transcript, then focus the
   * composer so the user can type the first message of a fresh conversation.
   * Always available (even on an empty transcript) — that's the point of the
   * button: it's the entry point for starting a new conversation by hand,
   * without having to run a loop first.
   */
  async function runReset() {
    setBusy(true);
    setError(null);
    try {
      await api.agentResetSession(projectPath);
      setSelectedId("active");
      await reload();
      if (mountedRef.current) setFocusNonce((n) => n + 1);
    } catch (err) {
      setError(describeError(err));
    } finally {
      if (mountedRef.current) setBusy(false);
    }
  }

  /**
   * Gracefully interrupt the in-flight turn (Stop button).
   *
   * Asks the backend to fire the interrupt oneshot; the read loop then writes
   * the graceful `interrupt` control_request, ends the turn, and emits a
   * synthesized `Result` event — which our channel handler turns into the
   * normal end-of-turn cleanup (clears streaming state, reloads transcript).
   * We DON'T optimistically flip `busy=false` here: the synthesized Result
   * arrives within a moment and does it, and optimistically clearing would
   * let the user fire a new turn before the process has actually stopped.
   * The live session + its context survive — the next send resumes.
   */
  async function runInterrupt() {
    if (!busy) return;
    try {
      await api.agentInterrupt(projectPath);
    } catch (err) {
      // Surface the error but let the turn keep running — the user can retry.
      setError(describeError(err));
    }
  }

  async function selectConversation(id: string) {
    setSelectedId(id);
    await loadConversation(id);
  }

  return {
    busy,
    conversations,
    error,
    focusNonce,
    isActiveView,
    loading,
    pendingPermission,
    pendingPlan,
    pendingQuestion,
    pendingUserText,
    planMode,
    planModeUsable,
    retrying,
    selectedId,
    streamingBlocks,
    streamingResult,
    turns,
    handleAlwaysAllow,
    handleAnswerPermission,
    handleAnswerPlan,
    handleAnswerQuestion,
    runInterrupt,
    runReset,
    runSendMessage,
    runStartLoop,
    selectConversation,
    setError,
    setPlanMode,
  };
}
