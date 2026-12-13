import { useState } from "react";
import { Play, RotateCcw, Loader2, History, ChevronDown, Square } from "lucide-react";
import { Chat } from "../detail/Chat";
import { TaskPanel } from "../detail/TaskPanel";
import { MultiAgentRuns } from "../detail/MultiAgentRuns";
import { PermissionModeBadge } from "../shared/PermissionModeBadge";
import { useSessionApprovals } from "./SessionApprovals";
import { useAgentSession } from "./useAgentSession";

function fmtWhen(iso: string): string {
  if (!iso) return "—";
  const then = Date.parse(iso);
  if (Number.isNaN(then)) return iso.replace("T", " ").replace(/Z$/, "");
  const diffMs = Date.now() - then;
  const mins = Math.floor(diffMs / 60_000);
  if (mins < 1) return "just now";
  if (mins < 60) return `${mins}m ago`;
  const hrs = Math.floor(mins / 60);
  if (hrs < 24) return `${hrs}h ago`;
  const days = Math.floor(hrs / 24);
  if (days < 7) return `${days}d ago`;
  // Beyond a week, show the absolute date — relative gets meaningless.
  return new Date(then).toLocaleDateString(undefined, {
    month: "short",
    day: "numeric",
  });
}

export function AgentSession({ projectPath }: { projectPath: string }) {
  const [historyOpen, setHistoryOpen] = useState(false);
  const {
    turns,
    loading,
    conversations,
    selectedId,
    busy,
    isActiveView,
    streamingBlocks,
    streamingResult,
    pendingUserText,
    retrying,
    error,
    autonomous,
    focusNonce,
    planMode,
    togglePlanMode,
    setError,
    runStartLoop,
    runSendMessage,
    runReset,
    runInterrupt,
    selectConversation,
  } = useAgentSession(projectPath);
  const approvals = useSessionApprovals(projectPath, setError);

  if (loading) {
    return (
      <div role="status" className="flex flex-col items-center justify-center py-12 gap-4 text-muted-foreground">
        <Loader2 aria-hidden="true" className="size-8 animate-spin" />
        <span className="text-sm">Loading conversation...</span>
      </div>
    );
  }

  return (
    <div className="relative flex h-full min-h-0 flex-1 flex-col">
      <div className="pointer-events-none absolute right-0 top-0 z-20 p-1">
        <TaskPanel projectPath={projectPath} />
      </div>

      <div className="mx-auto flex h-full min-h-0 w-full max-w-3xl flex-1 flex-col">
        <div className="mb-3 flex shrink-0 flex-wrap items-center gap-2 border-b border-border pb-3">
          <PermissionModeBadge mode={autonomous ? "autonomous" : "confirm"} />
          <button
            type="button"
            onClick={runStartLoop}
            disabled={busy || approvals.hasPending}
            className="inline-flex items-center gap-1.5 h-8 px-3 rounded-md bg-primary text-primary-foreground text-xs font-medium hover:opacity-90 transition disabled:opacity-50 disabled:cursor-not-allowed"
            title="Start / continue the next development loop"
          >
            {busy ? (
              <Loader2 className="size-3.5 animate-spin" />
            ) : (
              <Play className="size-3.5 fill-current" />
            )}
            Start next loop
          </button>
          {busy && (
            <button
              type="button"
              onClick={runInterrupt}
              className="inline-flex items-center gap-1.5 h-8 px-3 rounded-md bg-[color-mix(in_oklab,var(--destructive)_12%,transparent)] border border-[color-mix(in_oklab,var(--destructive)_40%,transparent)] text-destructive text-xs font-medium hover:bg-[color-mix(in_oklab,var(--destructive)_20%,transparent)] transition"
              title="Stop the current turn gracefully (the conversation context is kept)"
            >
              <Square className="size-3 fill-current" />
              Stop
            </button>
          )}
          <button
            type="button"
            onClick={runReset}
            disabled={busy || approvals.hasPending}
            className="inline-flex items-center gap-1.5 h-8 px-3 rounded-md bg-muted text-muted-foreground text-xs font-medium hover:bg-accent hover:text-foreground transition disabled:opacity-50 disabled:cursor-not-allowed"
            title="Archive the transcript and start a fresh conversation (type your first message below)"
          >
            <RotateCcw className="size-3.5" />
            New conversation
          </button>

          <div className="relative ml-auto">
            <button
              type="button"
              onClick={() => setHistoryOpen((v) => !v)}
              className={`inline-flex items-center gap-1.5 h-8 px-3 rounded-md text-xs font-medium transition ${
                selectedId !== "active"
                  ? "bg-primary/10 text-primary border border-primary/30"
                  : "bg-muted text-muted-foreground hover:bg-accent hover:text-foreground"
              }`}
              aria-expanded={historyOpen}
              title="Browse past conversations"
            >
              <History className="size-3.5" />
              <span>History</span>
              {conversations.length > 0 && (
                <span className="text-[10px] opacity-70">({conversations.length})</span>
              )}
              <ChevronDown className="size-3 opacity-70" />
            </button>

            {historyOpen && (
              <>
                {/* Click-away backdrop */}
                <div
                  className="fixed inset-0 z-10"
                  onClick={() => setHistoryOpen(false)}
                />
                <div className="absolute right-0 mt-1 w-80 max-w-[calc(100vw-4rem)] max-h-96 overflow-y-auto rounded-md border border-border bg-popover shadow-lg z-20 py-1 text-foreground">
                  {conversations.length === 0 ? (
                    <div className="px-3 py-4 text-xs text-muted-foreground text-center">
                      No conversations yet.
                    </div>
                  ) : (
                    conversations.map((c) => {
                      const isSel = c.id === selectedId;
                      return (
                        <button
                          key={c.id}
                          type="button"
                          onClick={() => {
                            setHistoryOpen(false);
                            void selectConversation(c.id);
                          }}
                          className={`w-full text-left px-3 py-2 flex flex-col gap-0.5 transition ${
                            isSel ? "bg-accent" : "hover:bg-accent/60"
                          }`}
                        >
                          <div className="flex items-center gap-2">
                            <span
                              className={`text-[9px] font-semibold uppercase tracking-wide px-1.5 py-0.5 rounded ${
                                c.kind === "active"
                                  ? "bg-primary/15 text-primary"
                                  : "bg-muted text-muted-foreground"
                              }`}
                            >
                              {c.kind === "active" ? "Active" : "Archived"}
                            </span>
                            <span className="text-[11px] text-muted-foreground ml-auto">
                              {fmtWhen(c.last_ts)}
                            </span>
                          </div>
                          <div className="text-xs text-foreground/90 truncate">
                            {c.loop_title || c.first_user_excerpt || (
                              <span className="italic text-muted-foreground">
                                (no prompts)
                              </span>
                            )}
                          </div>
                          <div className="text-[10px] text-muted-foreground">
                            {c.turn_count} {c.turn_count === 1 ? "turn" : "turns"}
                          </div>
                        </button>
                      );
                    })
                  )}
                </div>
              </>
            )}
          </div>
        </div>

        <MultiAgentRuns projectPath={projectPath} />

        <Chat
          projectPath={projectPath}
          turns={turns}
          streamingBlocks={isActiveView ? streamingBlocks : null}
          streamingResult={isActiveView ? streamingResult : null}
          pendingUserText={isActiveView ? pendingUserText : null}
          busy={busy}
          retrying={isActiveView ? retrying : null}
          autonomous={autonomous}
          error={error}
          onSend={runSendMessage}
          onClearError={() => setError(null)}
          focusNonce={focusNonce}
          approvals={approvals}
          planMode={planMode}
          onTogglePlanMode={togglePlanMode}
        />
      </div>
    </div>
  );
}
