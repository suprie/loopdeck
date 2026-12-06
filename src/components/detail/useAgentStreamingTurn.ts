import { useCallback, useRef } from "react";
import { Channel } from "@tauri-apps/api/core";
import type { AppError, Attachment, ClaudeEvent, ContentBlock } from "../../types";
import * as api from "../../lib/tauri";
import { usePendingInteractions } from "../../store/pendingInteractions";
import { useStreamingState } from "../../store/streamingState";

/**
 * Coerce any rejection into a human-readable string.
 *
 * Tauri command rejections arrive in several shapes depending on where they
 * originate — this normalizes all of them so the error banner never shows
 * blank/"undefined":
 * - Rust `AppError` → `{ message, kind }` (our serialized form)
 * - plain `Error` (JS throw) → `.message`
 * - string → as-is
 * - anything else → `String(err)` fallback
 */
export function describeError(err: unknown): string {
  if (err == null) return "Unknown error";
  if (typeof err === "string") return err;
  if (err instanceof Error) return err.message;
  const maybe = err as Partial<AppError> & { message?: unknown };
  if (typeof maybe.message === "string" && maybe.message.length > 0) {
    return maybe.message;
  }
  return String(err);
}

export function useAgentStreamingTurn(projectPath: string) {
  // Keep stream data by project so channel events can update it after navigation.
  const busy = useStreamingState((s) => s.byPath[projectPath]?.busy ?? false);
  const streamingBlocks = useStreamingState(
    (s) => s.byPath[projectPath]?.streamingBlocks ?? null,
  );
  const streamingResult = useStreamingState(
    (s) => s.byPath[projectPath]?.streamingResult ?? null,
  );
  const pendingUserText = useStreamingState(
    (s) => s.byPath[projectPath]?.pendingUserText ?? null,
  );
  const retrying = useStreamingState(
    (s) => s.byPath[projectPath]?.retrying ?? null,
  );
  const error = useStreamingState((s) => s.byPath[projectPath]?.error ?? null);

  // Block rapid repeat sends even before React renders the busy state.
  // Keep the guard through transcript reload so the next turn cannot preempt it.
  const busyRef = useRef(false);

  const setBusy = useCallback(
    (b: boolean) => useStreamingState.getState().patch(projectPath, { busy: b }),
    [projectPath],
  );
  const setError = useCallback(
    (e: string | null) => useStreamingState.getState().patch(projectPath, { error: e }),
    [projectPath],
  );
  const setStreamingResult = useCallback(
    (r: (ClaudeEvent & { type: "result" }) | null) =>
      useStreamingState.getState().patch(projectPath, { streamingResult: r }),
    [projectPath],
  );
  const setStreamingBlocks = useCallback(
    (
      next:
        | ContentBlock[]
        | null
        | ((prev: ContentBlock[] | null) => ContentBlock[] | null),
    ) => {
      const store = useStreamingState.getState();
      if (typeof next === "function") {
        const prev = store.byPath[projectPath]?.streamingBlocks ?? null;
        store.patch(projectPath, { streamingBlocks: next(prev) });
      } else {
        store.patch(projectPath, { streamingBlocks: next });
      }
    },
    [projectPath],
  );

  /**
   * Stream a loop start or a follow-up and reload the transcript when it ends.
   * An omitted prompt starts a loop. An empty prompt can send attachments.
   */
  async function runStreamingTurn(
    reload: () => Promise<void>,
    prompt?: string,
    usePlanMode = false,
    attachments: Attachment[] = [],
  ) {
    if (busyRef.current) return;
    busyRef.current = true;

    const {
      setQuestion: setPendingQuestion,
      clearQuestion: clearPendingQuestion,
      setPermission: setPendingPermission,
      clearPermission: clearPendingPermission,
      setPlan: setPendingPlan,
      clearPlan: clearPendingPlan,
    } = usePendingInteractions.getState();

    setBusy(true);
    setError(null);
    setStreamingBlocks([]);
    setStreamingResult(null);
    // Reset the live-task state for this turn so the floating TaskPanel starts
    // clean — the agent's TodoWrite always begins a fresh todo set per turn.
    useStreamingState.getState().patch(projectPath, { tasks: {} });

    const channel = new Channel<ClaudeEvent>();

    // The invoke completion and result event share the same turn cleanup.
    let resultHandled = false;

    channel.onmessage = (event: ClaudeEvent) => {
      // Keep updating the project store after the panel unmounts.
      // The reload callback guards its component state writes.

      switch (event.type) {
        case "text_delta":
          // Coalesce consecutive text deltas into the trailing text block so
          // the bubble doesn't fragment the reply into one block per delta.
          // A type change (e.g. thinking→text) starts a fresh block.
          setStreamingBlocks((prev) => {
            const next = prev ?? [];
            const last = next[next.length - 1];
            if (last && last.type === "text") {
              return [...next.slice(0, -1), { type: "text", text: last.text + event.text }];
            }
            return [...next, { type: "text", text: event.text }];
          });
          break;
        case "thinking_delta":
          setStreamingBlocks((prev) => {
            const next = prev ?? [];
            const last = next[next.length - 1];
            if (last && last.type === "thinking") {
              return [
                ...next.slice(0, -1),
                { type: "thinking", thinking: last.thinking + event.thinking },
              ];
            }
            return [...next, { type: "thinking", thinking: event.thinking }];
          });
          break;
        case "tool_use":
          // Questions and task updates have dedicated surfaces.
          if (event.name === "AskUserQuestion") break;
          if (event.name === "TaskCreate" || event.name === "TaskUpdate") break;
          setStreamingBlocks((prev) => [
            ...(prev ?? []),
            { type: "tool_use", name: event.name, input: event.input },
          ]);
          break;
        case "task_update": {
          useStreamingState.getState().applyTask(projectPath, event.task);
          break;
        }
        case "permission_request": {
          if (event.decision === "pending") {
            setPendingPermission(projectPath, {
              requestId: event.request_id,
              toolName: event.tool_name,
              input: event.input,
            });
          } else {
            // An older decision must not clear a newer card.
            const cur = usePendingInteractions.getState().permissions[projectPath];
            if (cur && cur.requestId === event.request_id) {
              clearPendingPermission(projectPath);
            }
          }
          break;
        }
        case "ask_user_question": {
          setPendingQuestion(projectPath, {
            requestId: event.request_id,
            questions: event.questions,
          });
          break;
        }
        case "plan_approval": {
          if (event.decision === "pending") {
            setPendingPlan(projectPath, {
              requestId: event.request_id,
              plan: event.plan,
            });
          } else {
            const cur = usePendingInteractions.getState().plans[projectPath];
            if (cur && cur.requestId === event.request_id) {
              clearPendingPlan(projectPath);
            }
          }
          break;
        }
        case "retrying": {
          useStreamingState.getState().patch(projectPath, {
            retrying: {
              attempt: event.attempt,
              maxAttempts: event.max_attempts,
              backoffMs: event.backoff_ms,
              error: event.error,
            },
          });
          break;
        }
        case "result":
          resultHandled = true;
          setStreamingResult(event);
          setBusy(false);
          useStreamingState.getState().patch(projectPath, { retrying: null });
          clearPendingQuestion(projectPath);
          clearPendingPermission(projectPath);
          clearPendingPlan(projectPath);

          if (event.is_error) {
            setError(event.result || "The agent turn ended in an error.");
          }

          // Keep the live reply visible until the persisted turn replaces it.
          // Clear the project store even if the panel has unmounted.
          void reload().finally(() => {
            setStreamingBlocks(null);
            setStreamingResult(null);
            useStreamingState.getState().patch(projectPath, { pendingUserText: null });
            // Leave the completed task list visible briefly after the turn.
            setTimeout(() => {
              useStreamingState.getState().patch(projectPath, { tasks: {} });
            }, 3500);
            busyRef.current = false;
          });
          break;
      }
    };

    try {
      if (prompt !== undefined) {
        await api.agentSendMessageStreaming(
          projectPath,
          prompt,
          channel,
          usePlanMode,
          attachments,
        );
      } else {
        await api.agentStartLoopStreaming(projectPath, channel);
      }

      // Clean up if the invoke completes without a result event.
      if (!resultHandled) {
        setStreamingBlocks(null);
        setStreamingResult(null);
        useStreamingState.getState().patch(projectPath, { tasks: {}, pendingUserText: null });
        setBusy(false);
        clearPendingQuestion(projectPath);
        clearPendingPermission(projectPath);
        clearPendingPlan(projectPath);
        busyRef.current = false;
        void reload();
      }
    } catch (err) {
      if ((err as Partial<AppError> | null)?.kind !== "turnStopped") {
        setError(describeError(err));
      }
      setStreamingBlocks(null);
      setStreamingResult(null);
      useStreamingState.getState().patch(projectPath, { tasks: {}, pendingUserText: null });
      setBusy(false);
      clearPendingQuestion(projectPath);
      clearPendingPermission(projectPath);
      clearPendingPlan(projectPath);
      busyRef.current = false;
      // Best-effort reload — a failed turn may still have been partially
      // recorded (user turn appended before send).
      void reload();
    }
  }

  return {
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
  };
}
