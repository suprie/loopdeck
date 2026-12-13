import { useCallback, useEffect, useRef, useState } from "react";
import { Channel } from "@tauri-apps/api/core";
import { useShallow } from "zustand/react/shallow";
import type { AppError, Attachment, ClaudeEvent, ConversationSummary, ConversationTurn } from "../../types";
import { describeError } from "../../lib/describeError";
import * as api from "../../lib/tauri";
import { useAppStore } from "../../store/appStore";
import { pendingInteractionLabel, usePendingInteractions } from "../../store/pendingInteractions";
import { useStreamingState } from "../../store/streamingState";

// Covers the entire command, including archive promotion and transcript reload.
const sessionActions = new Set<string>();

async function reconcilePending<Request extends { requestId: string; controlPath?: string }>(
  projectPath: string,
  getCurrent: () => Request | undefined,
  probe: (path: string) => Promise<Request | null>,
  setPending: (path: string, request: Request) => void,
  clearPending: (path: string) => void,
  isCancelled: () => boolean,
) {
  const previous = getCurrent();
  // A project-root probe cannot validate a request parked in a worktree.
  if (previous?.controlPath) return;
  try {
    const pending = await probe(projectPath);
    if (isCancelled() || getCurrent() !== previous) return;
    if (pending && pending.requestId !== previous?.requestId) {
      setPending(projectPath, pending);
    } else if (!pending && previous) {
      clearPending(projectPath);
    }
  } catch {
    // Probing is best-effort. Keep the last known request on failure.
  }
}

export function useAgentSession(projectPath: string) {
  const [turns, setTurns] = useState<ConversationTurn[]>([]);
  const [loading, setLoading] = useState(true);
  const [conversations, setConversations] = useState<ConversationSummary[]>([]);
  const [selectedId, setSelectedId] = useState("active");
  const [focusNonce, setFocusNonce] = useState(0);
  const [planMode, setPlanMode] = useState(false);
  const [planModeUsable, setPlanModeUsable] = useState(false);

  const { busy, streamingBlocks, streamingResult, pendingUserText, retrying, error } = useStreamingState(
    useShallow((state) => {
      const { busy, streamingBlocks, streamingResult, pendingUserText, retrying, error } = state.get(projectPath);
      return { busy, streamingBlocks, streamingResult, pendingUserText, retrying, error };
    }),
  );
  const autonomous = useAppStore(
    (state) => state.projects.find((project) => project.path === projectPath)?.autonomous ?? false,
  );
  const pendingAgentStart = useAppStore((state) => state.pendingAgentStart);

  const setError = useCallback((message: string | null) => {
    useStreamingState.getState().patch(projectPath, { error: message });
  }, [projectPath]);

  const mounted = useRef(false);
  const selection = useRef("active");
  const loadId = useRef(0);

  const loadConversation = useCallback(async (id: string) => {
    if (!mounted.current || selection.current !== id) return;
    const request = ++loadId.current;
    const stillSelected = () => mounted.current && selection.current === id && loadId.current === request;
    try {
      const data = await api.agentGetConversationById(projectPath, id);
      if (stillSelected()) setTurns(data);
    } catch (error) {
      if (stillSelected()) setError(describeError(error));
    }
  }, [projectPath, setError]);

  const refreshConversations = useCallback(async () => {
    if (!mounted.current) return;
    try {
      const list = await api.agentListConversations(projectPath);
      if (mounted.current) setConversations(list);
    } catch {
      // A missing history list does not prevent use of the active transcript.
    }
  }, [projectPath]);

  const reload = useCallback(async () => {
    await Promise.all([loadConversation("active"), refreshConversations()]);
  }, [loadConversation, refreshConversations]);

  useEffect(() => {
    mounted.current = true;
    let cancelled = false;
    let pollTimer: ReturnType<typeof setTimeout> | undefined;
    const isCancelled = () => cancelled;

    // The live store follows a turn across mounts. Probe only when no stream
    // owns the busy state, such as when attaching to a parked backend turn.
    async function recoverBusy() {
      const store = useStreamingState.getState();
      const snapshot = store.get(projectPath);
      if (sessionActions.has(projectPath) || snapshot.streamingBlocks !== null) return;
      try {
        const backendBusy = await api.agentIsBusy(projectPath);
        if (cancelled || sessionActions.has(projectPath)) return;
        const current = store.get(projectPath);
        if (current.streamingBlocks !== null) return;
        if (current === snapshot && backendBusy !== current.busy) {
          store.patch(projectPath, { busy: backendBusy });
        }
        if (backendBusy || (current !== snapshot && current.busy)) {
          pollTimer = setTimeout(() => void recoverBusy(), 1500);
        }
      } catch {
        if (!cancelled && snapshot.busy) {
          pollTimer = setTimeout(() => void recoverBusy(), 2000);
        }
      }
    }

    const pending = usePendingInteractions.getState();
    async function initialize() {
      await Promise.all([
        recoverBusy(),
        reconcilePending(projectPath, () => usePendingInteractions.getState().questions[projectPath],
          api.agentPendingQuestion, pending.setQuestion, pending.clearQuestion, isCancelled),
        reconcilePending(projectPath, () => usePendingInteractions.getState().permissions[projectPath],
          api.agentPendingPermission, pending.setPermission, pending.clearPermission, isCancelled),
        reconcilePending(projectPath, () => usePendingInteractions.getState().plans[projectPath],
          api.agentPendingPlan, pending.setPlan, pending.clearPlan, isCancelled),
      ]);
      if (cancelled) return;
      await reload();
      if (!cancelled) setLoading(false);
    }

    const unsubscribe = useStreamingState.subscribe((state, previous) => {
      // Another mount can finish a turn while this one is viewing the project.
      if (previous.byPath[projectPath]?.busy && !state.byPath[projectPath]?.busy) void reload();
    });
    void initialize();

    return () => {
      cancelled = true;
      mounted.current = false;
      loadId.current += 1;
      clearTimeout(pollTimer);
      unsubscribe();
    };
  }, [projectPath, reload]);

  useEffect(() => {
    let cancelled = false;
    api.getAgentConfig().then((config) => {
      if (!cancelled) setPlanModeUsable((config?.harness ?? "claude") === "claude");
    }).catch(() => {
      // An unknown harness cannot safely offer Claude's plan mode.
    });
    return () => {
      cancelled = true;
    };
  }, []);

  async function selectConversation(id: string) {
    if (!mounted.current) return;
    selection.current = id;
    setSelectedId(id);
    setError(null);
    await loadConversation(id);
  }

  const performAction = useCallback(async (action: () => Promise<void>) => {
    const store = useStreamingState.getState();
    if (sessionActions.has(projectPath) || store.get(projectPath).busy ||
        pendingInteractionLabel(usePendingInteractions.getState(), projectPath)) return;

    sessionActions.add(projectPath);
    store.patch(projectPath, { busy: true, error: null });
    try {
      await action();
    } catch (error) {
      if ((error as Partial<AppError> | null)?.kind !== "turnStopped") setError(describeError(error));
    } finally {
      sessionActions.delete(projectPath);
      store.patch(projectPath, { busy: false });
    }
  }, [projectPath, setError]);

  const streamTurn = useCallback(async (prompt?: string, usePlanMode = false, attachments: Attachment[] = []) => {
    const stream = useStreamingState.getState();
    const pending = usePendingInteractions.getState();
    stream.beginTurn(projectPath);
    if (prompt !== undefined) stream.patch(projectPath, { pendingUserText: prompt });

    const channel = new Channel<ClaudeEvent>();
    let finished = false;
    channel.onmessage = (event) => {
      // Shared state outlives the session view that started the IPC call.
      if (finished) return;
      switch (event.type) {
        case "text_delta":
          stream.appendTextDelta(projectPath, event.text);
          break;
        case "thinking_delta":
          stream.appendThinkingDelta(projectPath, event.thinking);
          break;
        case "tool_use":
          if (!["AskUserQuestion", "TaskCreate", "TaskUpdate"].includes(event.name)) {
            stream.appendBlock(projectPath, { type: "tool_use", name: event.name, input: event.input });
          }
          break;
        case "task_update":
          stream.applyTask(projectPath, event.task);
          break;
        case "permission_request": {
          const current = usePendingInteractions.getState().permissions[projectPath];
          if (event.decision === "pending") {
            pending.setPermission(projectPath, {
              requestId: event.request_id,
              toolName: event.tool_name,
              input: event.input,
            });
          } else if (!current?.controlPath && current?.requestId === event.request_id) {
            pending.clearPermission(projectPath);
          }
          break;
        }
        case "ask_user_question":
          pending.setQuestion(projectPath, {
            requestId: event.request_id,
            questions: event.questions,
          });
          break;
        case "plan_approval": {
          const current = usePendingInteractions.getState().plans[projectPath];
          if (event.decision === "pending") {
            pending.setPlan(projectPath, { requestId: event.request_id, plan: event.plan });
          } else if (!current?.controlPath && current?.requestId === event.request_id) {
            pending.clearPlan(projectPath);
          }
          break;
        }
        case "retrying":
          stream.patch(projectPath, {
            streamingResult: null,
            retrying: {
              attempt: event.attempt,
              maxAttempts: event.max_attempts,
              backoffMs: event.backoff_ms,
              error: event.error,
            },
          });
          break;
        case "result":
          stream.patch(projectPath, { streamingResult: event, retrying: null });
          break;
      }
    };

    try {
      if (prompt === undefined) {
        await api.agentStartLoopStreaming(projectPath, channel);
      } else {
        await api.agentSendMessageStreaming(projectPath, prompt, channel, usePlanMode, attachments);
      }
      const result = stream.get(projectPath).streamingResult;
      if (result?.is_error) setError(result.result || "The agent turn ended in an error.");
    } finally {
      finished = true;
      const current = usePendingInteractions.getState();
      if (!current.questions[projectPath]?.controlPath) pending.clearQuestion(projectPath);
      if (!current.permissions[projectPath]?.controlPath) pending.clearPermission(projectPath);
      if (!current.plans[projectPath]?.controlPath) pending.clearPlan(projectPath);

      // The command writes the transcript before it settles. Keep the stream
      // visible until the persisted turn arrives.
      await reload();
      const { tasks } = stream.get(projectPath);
      stream.patch(projectPath, {
        streamingBlocks: null,
        streamingResult: null,
        pendingUserText: null,
        retrying: null,
      });
      if (Object.keys(tasks).length > 0) {
        setTimeout(() => {
          if (stream.get(projectPath).tasks === tasks) stream.patch(projectPath, { tasks: {} });
        }, 3500);
      }
    }
  }, [projectPath, reload, setError]);

  const runStartLoop = useCallback(() => performAction(async () => {
    selection.current = "active";
    if (mounted.current) setSelectedId("active");
    await loadConversation("active");
    await streamTurn();
  }), [loadConversation, performAction, streamTurn]);

  const runSendMessage = (input: string, attachments: Attachment[] = []) => {
    const prompt = input.trim();
    if (!prompt && attachments.length === 0) return;
    return performAction(async () => {
      if (selection.current !== "active") {
        await api.agentPromoteToActive(projectPath, selection.current);
        await selectConversation("active");
        await refreshConversations();
      }
      setPlanMode(false);
      await streamTurn(prompt, planMode && planModeUsable, attachments);
    });
  };

  const runReset = () => performAction(async () => {
    await api.agentResetSession(projectPath);
    await selectConversation("active");
    await refreshConversations();
    if (mounted.current) setFocusNonce((nonce) => nonce + 1);
  });

  async function runInterrupt() {
    if (!useStreamingState.getState().get(projectPath).busy) return;
    try {
      await api.agentInterrupt(projectPath);
    } catch (error) {
      setError(describeError(error));
    }
  }

  useEffect(() => {
    if (loading || pendingAgentStart !== projectPath) return;
    const store = useAppStore.getState();
    if (store.pendingAgentStart !== projectPath) return;
    store.setPendingAgentStart(null);
    void runStartLoop();
  }, [loading, pendingAgentStart, projectPath, runStartLoop]);

  return {
    turns,
    loading,
    conversations,
    selectedId,
    busy,
    isActiveView: selectedId === "active",
    streamingBlocks,
    streamingResult,
    pendingUserText,
    retrying,
    error,
    autonomous,
    focusNonce,
    planMode,
    togglePlanMode: planModeUsable ? () => setPlanMode((value) => !value) : undefined,
    setError,
    runStartLoop,
    runSendMessage,
    runReset,
    runInterrupt,
    selectConversation,
  };
}
