import { useState, type Ref, type UIEventHandler } from "react";
import {
  AlertTriangle,
  Bot,
  Brain,
  ChevronDown,
  ChevronRight,
  Clock,
  Loader2,
  Repeat,
  RotateCw,
  User,
} from "lucide-react";
import type { Attachment, ClaudeEvent, ContentBlock, ConversationTurn, ToolCall } from "../../types";
import { attachmentSrc } from "../../lib/attachments";
import { Markdown } from "../shared/Markdown";
import {
  coalesceContentBlocks,
  describeTool,
  fmtDuration,
  groupLoopRuns,
  isOverloadError,
  sanitise,
} from "./chatUtils";

export interface ChatTranscriptProps {
  /** Completed conversation turns to display. */
  turns: ConversationTurn[];
  /**
   * Currently accumulating streaming content blocks, in arrival order
   * (null when nothing is streaming — hides the streaming bubble). Each
   * text/thinking delta coalesces into the trailing same-type block; each
   * tool_use is its own block. This is what lets the bubble render a turn
   * exactly as it unfolded instead of a fixed thinking→tools→text grouping.
   */
  streamingBlocks: ContentBlock[] | null;
  /**
   * The terminal Result event, if it has arrived while the streaming bubble is
   * still visible (arrives before the transcript reload replaces it). Carries
   * usage, duration, and is_error for the meta row. */
  streamingResult: (ClaudeEvent & { type: "result" }) | null;
  /**
   * The user's message for the in-flight turn, rendered as an ephemeral user
   * bubble above the streaming bubble. This is carried OUTSIDE `turns` (which
   * only holds canonical disk records) so the optimistic display can't race
   * with the transcript reload and double the bubble. Clears when the turn ends
   * and the canonical user turn lands in `turns`. `null` for loop starts.
   */
  pendingUserText: string | null;
  /** Whether a request is currently in flight (Start or Send). */
  busy: boolean;
  /**
   * Whether this project is in autonomous mode. When true, mutating tool calls
   * (Bash, Edit, Write, MCP) render an amber "auto-approved" tag — a per-turn
   * audit cue so the morning review can see at a glance what the agent did
   * without asking. Derived from the project flag (not per-event) so it's
   * stable across a turn; precise per-event attribution is a follow-up.
   */
  autonomous?: boolean;
  /**
   * Active transient-overload retry state for the in-flight turn, or `null`.
   * When set, renders an inline "Retrying 2/9 in 4s… (overloaded)" row so the
   * agent doesn't look frozen during a gateway 529 backoff window. Cleared by
   * the next terminal result.
   */
  retrying: {
    attempt: number;
    maxAttempts: number;
    backoffMs: number;
    error: string;
  } | null;
  /** Whether to show the archive empty-state copy. */
  readOnly?: boolean;
}

interface ChatMessageListProps extends ChatTranscriptProps {
  scrollRef: Ref<HTMLDivElement>;
  onScroll: UIEventHandler<HTMLDivElement>;
  onRetrySend?: (text: string, attachments: Attachment[]) => void;
}

export function ChatMessageList({
  turns,
  streamingBlocks,
  streamingResult,
  pendingUserText,
  busy,
  autonomous = false,
  retrying,
  readOnly = false,
  scrollRef,
  onScroll,
  onRetrySend,
}: ChatMessageListProps) {
  const isStreaming = streamingBlocks !== null;
  const isEmpty = turns.length === 0 && !isStreaming && !busy;

  function retryLastPrompt() {
    const lastUser = [...turns]
      .reverse()
      .find((turn) => turn.role === "user" && (turn.text ?? "").trim());
    if (lastUser) {
      onRetrySend?.(lastUser.text.trim(), lastUser.attachments ?? []);
    }
  }

  return (
    <div
      ref={scrollRef}
      onScroll={onScroll}
      className="flex-1 min-h-0 overflow-y-auto space-y-3 pr-1"
    >
      {/* Empty state */}
      {isEmpty && (
        <div className="flex flex-col items-center justify-center py-16 text-center">
          <Bot size={32} className="text-muted-foreground/30 mb-3" />
          {readOnly ? (
            <>
              <h3 className="text-sm font-semibold text-foreground mb-1.5">
                This conversation is empty
              </h3>
              <p className="text-xs text-muted-foreground max-w-xs leading-relaxed">
                Read-only view — pick another conversation from the history
                list, or start a new one to send messages.
              </p>
            </>
          ) : (
            <>
              <h3 className="text-sm font-semibold text-foreground mb-1.5">
                No conversation yet
              </h3>
              <p className="text-xs text-muted-foreground max-w-xs leading-relaxed">
                Type a message below to start a conversation, or press{" "}
                <strong>Start next loop</strong> to have the agent work the
                next step from{" "}
                <code className="font-mono text-[11px] bg-muted px-1 py-0.5 rounded">
                  .loopdeck/loops.md
                </code>
                .
              </p>
            </>
          )}
        </div>
      )}

      {/* Completed turns (persisted transcript).
          Auto-built loop prompts (source: "loop") are collapsed into compact
          LoopStepRow markers so consecutive "Start next loop" clicks don't
          pile up as identical user bubbles. Real user + assistant turns
          render as full bubbles. */}
      {groupLoopRuns(turns).map((item, i) =>
        item.kind === "loop-run" ? (
          <LoopStepRow key={i} subject={item.subject} count={item.count} />
        ) : (
          <TurnBubble
            key={i}
            turn={item.turn}
            autonomous={autonomous}
            onRetryOverload={onRetrySend ? retryLastPrompt : undefined}
          />
        ),
      )}

      {/* A mid-stream reload can include the user turn. Hide the optimistic
          bubble when the persisted transcript already has matching text. */}
      {pendingUserText &&
        !turns.some(
          (t) =>
            t.role === "user" &&
            (t.text ?? "").trim() === pendingUserText.trim(),
        ) && (
          <TurnBubble
            turn={{
              ts: new Date().toISOString(),
              role: "user",
              source: "user",
              text: pendingUserText,
            }}
          />
        )}

      {/* Streaming bubble — live token accumulation via Channel */}
      {isStreaming && (
        <StreamingBubble
          blocks={streamingBlocks ?? []}
          result={streamingResult}
          autonomous={autonomous}
        />
      )}

      {/* Busy indicator when awaiting the first token. */}
      {busy && !isStreaming && (
        <div className="flex items-center gap-2 text-xs text-muted-foreground pl-1">
          <Loader2 className="size-3.5 animate-spin" />
          <span>Agent is working&hellip;</span>
        </div>
      )}

      {/* Retry indicator during a transient gateway overload (e.g. 529).
          The backend emits a `retrying` event between a failed attempt and
          its backoff-delayed retry; without this row the agent looks frozen
          in that window (the failed attempt's Result already landed, the next
          hasn't started). Amber to read as "transient, recovering" rather
          than the red error banner. */}
      {retrying && (
        <div className="flex items-center gap-2 text-xs text-amber-600 dark:text-amber-400 pl-1">
          <Loader2 className="size-3.5 animate-spin" />
          <span>
            Gateway overloaded — retrying {retrying.attempt}/
            {retrying.maxAttempts} in {Math.round(retrying.backoffMs / 1000)}
            s&hellip;
          </span>
        </div>
      )}
    </div>
  );
}

/**
 * A collapsed row for one or more consecutive auto-built loop prompts.
 *
 * `build_next_loop_prompt` (Rust) generates long boilerplate user turns every
 * time the user clicks "Start next loop" — these aren't messages the human
 * typed, so rendering them as right-aligned user bubbles buries real input
 * under repetitive machine-generated text. Instead we render a compact,
 * left-aligned system row: a loop icon, the extracted step subject (e.g.
 * "Frontend chat UI"), and — when the click fired more than once before a turn
 * completed — an "× N" repeat badge.
 *
 * It reads as a labelled activity marker ("ran loop: …") rather than a
 * simulated user message, which is what makes the transcript scannable.
 */
function LoopStepRow({ subject, count }: { subject: string; count: number }) {
  return (
    <div className="flex justify-start pl-1">
      <div className="inline-flex items-center gap-2 rounded-md border border-border bg-muted/40 px-2.5 py-1 text-[11px] text-muted-foreground">
        <Repeat className="size-3 text-primary shrink-0" />
        <span className="font-medium">Ran loop</span>
        <span className="text-foreground/80 truncate max-w-md">{subject}</span>
        {count > 1 && (
          <span
            className="ml-1 inline-flex items-center justify-center min-w-[1.25rem] h-4 px-1 rounded-full bg-primary/15 text-primary text-[9px] font-semibold"
            title={`${count} consecutive auto-prompts collapsed`}
          >
            ×{count}
          </span>
        )}
      </div>
    </div>
  );
}

/**
 * Friendly overload-retry banner shown inside an error bubble when the turn
 * failed because the gateway (e.g. `api.z.ai`) was overloaded long enough to
 * exhaust all retries. Replaces the raw `API Error: 529 [...]` text with a
 * plain-language explanation + a **Retry** button that re-sends the last user
 * prompt (which itself runs the full retry loop again, giving the service
 * another window to recover).
 *
 * Amber (not destructive-red) to read as "transient, recoverable" rather than
 * a hard model error. The raw error text is still recorded in the transcript
 * for debugging; this banner just renders on top of it.
 */
function OverloadBanner({ onRetry }: { onRetry: () => void }) {
  return (
    <div className="mb-2 rounded-md border border-amber-500/40 bg-amber-500/10 p-2.5 text-xs">
      <div className="flex items-center gap-1.5 font-medium text-amber-600 dark:text-amber-400">
        <AlertTriangle size={12} />
        <span>Gateway was overloaded</span>
      </div>
      <p className="mt-1 leading-relaxed text-foreground/80">
        The service was overloaded long enough to exhaust automatic retries. It
        may have recovered — try again now.
      </p>
      <button
        type="button"
        onClick={onRetry}
        className="mt-2 inline-flex h-7 items-center gap-1.5 rounded-md bg-amber-500 px-3 text-[11px] font-medium text-amber-950 transition hover:bg-amber-400"
      >
        <RotateCw size={11} />
        Retry now
      </button>
    </div>
  );
}

/**
 * A single completed conversation turn from the persisted transcript.
 *
 * Renders user turns as right-aligned primary bubbles and assistant turns as
 * left-aligned card bubbles with optional error flag, duration, and token usage
 * meta.  This component is used for turns loaded from disk — it does not stream.
 */
function TurnBubble({
  turn,
  onRetryOverload,
  autonomous = false,
}: {
  turn: ConversationTurn;
  /** Re-send the last user prompt when the user clicks Retry on an overload
   *  error bubble when retrying is available. */
  onRetryOverload?: () => void;
  /** When true, mutating tool calls render the "auto-approved" tag. Threaded
   *  through to BlockList → ToolUseBlock. */
  autonomous?: boolean;
}) {
  const isUser = turn.role === "user";
  const isError = turn.is_error ?? false;
  // Overload errors get the friendly amber treatment (banner + Retry button)
  // instead of destructive-red. Detected client-side from the result text so
  // the transcript stays truthful without a new error_kind field.
  const isOverload = isError && isOverloadError(turn.text);

  return (
    <div className={`flex gap-2.5 ${isUser ? "flex-row-reverse" : ""}`}>
      {/* Avatar */}
      <div
        className={`size-7 shrink-0 rounded-full grid place-items-center ${
          isUser
            ? "bg-muted text-muted-foreground"
            : "bg-[color-mix(in_oklab,var(--primary)_18%,transparent)] text-[var(--primary)]"
        }`}
      >
        {isUser ? <User className="size-3.5" /> : <Bot className="size-3.5" />}
      </div>

      {/* Bubble */}
      <div
        className={`min-w-0 max-w-[85%] rounded-lg px-3.5 py-2.5 ${
          isUser
            ? "bg-primary text-primary-foreground"
            : isOverload
              ? "bg-amber-500/5 border border-amber-500/30 text-foreground"
              : isError
                ? "bg-[color-mix(in_oklab,var(--destructive)_10%,transparent)] border border-[color-mix(in_oklab,var(--destructive)_28%,transparent)] text-foreground"
                : "bg-card border border-border text-foreground"
        }`}
      >
        {/* Meta row for assistant turns: error flag / duration / usage. */}
        {!isUser && (
          <div className="flex items-center gap-2 mb-1 flex-wrap">
            {turn.interrupt_kind === "stopped" && (
              <span className="text-[10px] font-semibold uppercase tracking-wider text-muted-foreground">
                Stopped
              </span>
            )}
            {isError && (
              <span
                className={`inline-flex items-center gap-1 text-[10px] font-semibold uppercase tracking-wider ${
                  isOverload
                    ? "text-amber-600 dark:text-amber-400"
                    : "text-destructive"
                }`}
              >
                {/* Truthful label per interrupt_kind: the recurring "error"
                    bubbles were mostly approval timeouts, not model errors or
                    process crashes. The body text already explains the cause;
                    this tag is the at-a-glance cue. Overload gets its own amber
                    tag so the bubble reads as transient, not a hard failure. */}
                {isOverload ? (
                  <>
                    <AlertTriangle size={10} /> overloaded
                  </>
                ) : turn.interrupt_kind === "approval_timeout" ||
                  turn.interrupt_kind === "question_timeout" ? (
                  <>
                    <Clock size={10} /> timed out
                  </>
                ) : turn.interrupt_kind === "interrupted" || turn.interrupt_kind === "process_exited" ? (
                  <>
                    <AlertTriangle size={10} /> interrupted
                  </>
                ) : (
                  <>
                    <AlertTriangle size={10} /> error
                  </>
                )}
              </span>
            )}
            {turn.duration_ms != null && turn.duration_ms > 0 && (
              <span className="text-[10px] text-muted-foreground">
                {fmtDuration(turn.duration_ms)}
              </span>
            )}
            {turn.usage && (
              <span className="text-[10px] text-muted-foreground">
                {turn.usage.input_tokens.toLocaleString()}&rarr;
                {turn.usage.output_tokens.toLocaleString()} tok
                {turn.usage.total_cost_usd > 0 &&
                  ` · $${turn.usage.total_cost_usd.toFixed(4)} total`}
              </span>
            )}
          </div>
        )}

        {/* Friendly overload banner: replaces the raw 529 text as the focal
            affordance when the turn died from an exhausted-overload retry.
            Rendered above the (still-truthful) body text. The Retry button
            re-sends the last user prompt, which runs the full retry loop
            again — giving the gateway another window to recover. */}
        {isOverload && onRetryOverload && (
          <OverloadBanner onRetry={onRetryOverload} />
        )}

        {/* Assistant body. Prefer the ordered `blocks` view (arrival-order
            rendering) when the turn recorded it; otherwise fall back to the
            legacy fixed grouping (thinking → tools → text) so old transcripts
            keep rendering exactly as before. User turns render their `text`
            directly via the `isUser` branch below. Task lifecycle rows are
            intentionally NOT rendered here — tasks have their own dedicated
            floating TaskPanel during a live turn, and a per-row list in the
            transcript just duplicated that surface as clutter. The `turn.tasks`
            array is still persisted on disk for a future Tasks panel. */}
        {isUser ? (
          // User turns: render the prompt text once. (Previously this was
          // duplicated — the fallback ternary below also rendered user text,
          // so every user bubble showed its message twice.)
          <>
            {turn.attachments && turn.attachments.length > 0 && (
              <div className="mb-1.5 flex flex-wrap gap-1.5">
                {turn.attachments.map((attachment, i) => (
                  <img
                    key={i}
                    src={attachmentSrc(attachment)}
                    alt={`Attached image ${i + 1}`}
                    className="max-h-40 max-w-full rounded border border-border/60 object-contain"
                  />
                ))}
              </div>
            )}
            {turn.text.trim() && (
              <p className="text-sm leading-relaxed whitespace-pre-wrap break-words">
                {sanitise(turn.text)}
              </p>
            )}
          </>
        ) : turn.blocks && turn.blocks.length > 0 ? (
          <BlockList blocks={turn.blocks} autonomous={autonomous} />
        ) : (
          <>
            <ThinkingBlock thinking={turn.thinking ?? ""} />
            <ToolList tools={turn.tool_calls ?? []} />
            <div className="text-sm leading-relaxed break-words">
              <Markdown>{sanitise(turn.text)}</Markdown>
            </div>
          </>
        )}
      </div>
    </div>
  );
}

/**
 * Collapsible thinking section.
 *
 * The model's reasoning chain (extended thinking) can be very long.  We collapse
 * it behind a toggle so it doesn't drown the assistant's actual answer.  The
 * character count gives a hint of how much content is hidden.
 */
function ThinkingBlock({ thinking }: { thinking: string }) {
  const [open, setOpen] = useState(false);

  if (!thinking) return null;

  return (
    <div className="mb-2">
      <button
        onClick={() => setOpen(!open)}
        className="inline-flex items-center gap-1 mb-2 text-[10px] text-muted-foreground hover:text-foreground transition-colors"
      >
        {open ? <ChevronDown size={12} /> : <ChevronRight size={12} />}
        <Brain size={11} />
        <span>{open ? "Hide thinking" : "Show thinking"}</span>
        {!open && (
          <span className="text-[9px] opacity-50">
            ({thinking.length.toLocaleString()} chars)
          </span>
        )}
      </button>
      {open && (
        <div className="p-2.5 rounded-md bg-muted/60 border border-border/60 text-xs text-muted-foreground italic leading-relaxed whitespace-pre-wrap break-words max-h-48 overflow-y-auto font-mono">
          {sanitise(thinking)}
        </div>
      )}
    </div>
  );
}

/**
 * Live activity list of tool calls during a streaming turn.
 *
 * During an agentic turn the model may make many tool calls (Read, Edit, Bash,
 * …) before emitting any text. Rendering them as they arrive gives the user
 * concrete feedback that the agent is working, not stuck. Each entry shows the
 * tool name and the most relevant input field (file path, command, etc.).
 */
function ToolList({ tools }: { tools: ToolCall[] }) {
  // `AskUserQuestion` is rendered as its own pinned question card, not as a
  // transcript activity row — filter it out so old transcripts (which still
  // carry the persisted tool_use entry) don't show a redundant
  // `› AskUserQuestion · {json}` line above where the card was.
  const visible = tools.filter((t) => t.name !== "AskUserQuestion");
  if (visible.length === 0) return null;
  return (
    <ul className="mb-2 space-y-1">
      {visible.map((tool, i) => (
        <li
          key={i}
          className="flex items-start gap-1.5 text-[11px] text-muted-foreground leading-relaxed"
        >
          <span className="text-[var(--primary)] mt-0.5">›</span>
          <span className="font-mono break-all">
            {sanitise(describeTool(tool.name, tool.input))}
          </span>
        </li>
      ))}
    </ul>
  );
}

/**
 * A single tool-use block, rendered as one indented activity row.
 *
 * Shared between `BlockList` (arrival-order rendering) and kept visually
 * identical to the legacy `ToolList` entries so live and persisted turns look
 * the same.
 */
/** Tools that require manual approval under `ConfirmChanges` mode (mirrors the
 *  backend `MANUAL_APPROVAL_TOOLS` + `mcp__*` prefix). Under autonomous mode
 *  these are the calls that were self-approved — tagged "auto-approved" in the
 *  transcript so the morning review can see what ran without asking. */
function wouldRequireApproval(name: string): boolean {
  const MANUAL = ["Bash", "Edit", "Write", "NotebookEdit", "WebFetch"];
  return MANUAL.includes(name) || name.startsWith("mcp__");
}

function ToolUseBlock({
  name,
  input,
  autoApproved = false,
}: {
  name: string;
  input: string;
  /** Show the amber "auto-approved" tag — set when the project is autonomous
   *  AND this tool would normally require manual approval. */
  autoApproved?: boolean;
}) {
  return (
    <div className="mb-2 flex items-start gap-1.5 text-[11px] text-muted-foreground leading-relaxed">
      <span className="text-[var(--primary)] mt-0.5">›</span>
      <span className="font-mono break-all">
        {sanitise(describeTool(name, input))}
      </span>
      {autoApproved && (
        <span
          title="Auto-approved by the autonomous-mode policy (no manual approval needed). The destructive floor still applied."
          className="ml-1 inline-flex shrink-0 items-center gap-0.5 rounded border border-amber-500/40 bg-amber-500/10 px-1 py-px text-[9px] font-medium uppercase tracking-wide text-amber-600 dark:text-amber-400"
        >
          auto
        </span>
      )}
    </div>
  );
}

/**
 * Render an ordered sequence of assistant content blocks in **arrival order**.
 *
 * This is the order-preserving counterpart to the legacy fixed grouping
 * (`ThinkingBlock` + `ToolList` + a single `<p>`). Each block is rendered in
 * sequence: thinking blocks reuse `ThinkingBlock` (each independently
 * collapsible), tool-use blocks reuse `ToolUseBlock`, text blocks render as
 * paragraphs. While streaming, a blinking cursor is shown after the trailing
 * text block for the typewriter feel.
 *
 * @param streaming  true while the turn is still arriving (controls the cursor).
 */
function BlockList({
  blocks,
  streaming = false,
  autonomous = false,
}: {
  blocks: ContentBlock[];
  streaming?: boolean;
  /** When true, mutating tool calls render the "auto-approved" tag. */
  autonomous?: boolean;
}) {
  const displayBlocks = coalesceContentBlocks(blocks);

  // Index of the last text block, so the cursor attaches only there.
  let lastTextIndex = -1;
  if (streaming) {
    for (let i = displayBlocks.length - 1; i >= 0; i--) {
      if (displayBlocks[i].type === "text") {
        lastTextIndex = i;
        break;
      }
    }
  }

  return (
    <>
      {displayBlocks.map((block, i) => {
        if (block.type === "thinking") {
          return <ThinkingBlock key={i} thinking={block.thinking} />;
        }
        if (block.type === "tool_use") {
          // `AskUserQuestion` is surfaced as its own pinned question card, not
          // as a transcript activity row — skip it so neither the live stream
          // nor a reloaded transcript shows the redundant
          // `› AskUserQuestion · {questions json}` line.
          if (block.name === "AskUserQuestion") return null;
          return (
            <ToolUseBlock
              key={i}
              name={block.name}
              input={block.input}
              autoApproved={autonomous && wouldRequireApproval(block.name)}
            />
          );
        }
        const isTrailing = i === lastTextIndex;
        return (
          <div key={i} className="text-sm leading-relaxed break-words">
            <Markdown>{sanitise(block.text)}</Markdown>
            {streaming && isTrailing && (
              <span className="inline-block w-1.5 h-4 ml-0.5 bg-primary animate-pulse align-middle rounded-sm" />
            )}
          </div>
        );
      })}
    </>
  );
}

/**
 * Live-updating streaming bubble — shows tokens as they arrive via the Tauri
 * Channel.
 *
 * Unlike `TurnBubble` (canonical persisted transcript), this component
 * accumulates `TextDelta` and `ThinkingDelta` events in real time so the user
 * sees the assistant's response as it is generated.  Once the terminal `Result`
 * event arrives, the bubble shows usage/duration meta and the spinner avatar
 * switches to a Bot icon.  The next transcript reload replaces this component
 * with a persisted `TurnBubble`.
 */
function StreamingBubble({
  blocks,
  result,
  autonomous = false,
}: {
  blocks: ContentBlock[];
  result: (ClaudeEvent & { type: "result" }) | null;
  /** When true, mutating tool calls render the "auto-approved" tag. */
  autonomous?: boolean;
}) {
  const isComplete = result !== null;
  const isError = result?.is_error ?? false;
  // Overload errors render amber + an "overloaded" tag here too, so there's no
  // red flash before the transcript reload swaps this for the canonical
  // TurnBubble (which carries the full friendly banner + Retry button).
  const isOverload = isError && isOverloadError(result?.result);
  const hasContent = blocks.length > 0;

  return (
    <div className="flex gap-2.5">
      {/* Avatar — spinner while streaming, Bot once the Result arrives. */}
      <div className="size-7 shrink-0 rounded-full grid place-items-center bg-[color-mix(in_oklab,var(--primary)_18%,transparent)] text-[var(--primary)]">
        {isComplete ? (
          <Bot className="size-3.5" />
        ) : (
          <Loader2 className="size-3.5 animate-spin" />
        )}
      </div>

      {/* Bubble */}
      <div
        className={`min-w-0 max-w-[85%] rounded-lg px-3.5 py-2.5 ${
          isOverload
            ? "bg-amber-500/5 border border-amber-500/30 text-foreground"
            : isError
              ? "bg-[color-mix(in_oklab,var(--destructive)_10%,transparent)] border border-[color-mix(in_oklab,var(--destructive)_28%,transparent)] text-foreground"
              : "bg-card border border-border text-foreground"
        }`}
      >
        {/* Meta row — usage / duration appear once the Result arrives. */}
        {isComplete && (
          <div className="flex items-center gap-2 mb-1 flex-wrap">
            {isError && (
              <span
                className={`inline-flex items-center gap-1 text-[10px] font-semibold uppercase tracking-wider ${
                  isOverload
                    ? "text-amber-600 dark:text-amber-400"
                    : "text-destructive"
                }`}
              >
                {isOverload ? (
                  <>
                    <AlertTriangle size={10} /> overloaded
                  </>
                ) : (
                  <>
                    <AlertTriangle size={10} /> error
                  </>
                )}
              </span>
            )}
            {result.duration_ms > 0 && (
              <span className="text-[10px] text-muted-foreground">
                {fmtDuration(result.duration_ms)}
              </span>
            )}
            {result.usage && (
              <span className="text-[10px] text-muted-foreground">
                {result.usage.input_tokens.toLocaleString()}&rarr;
                {result.usage.output_tokens.toLocaleString()} tok
                {result.usage.total_cost_usd > 0 &&
                  ` · $${result.usage.total_cost_usd.toFixed(4)} total`}
              </span>
            )}
          </div>
        )}

        {/* Ordered content blocks — rendered exactly as they arrived. */}
        {hasContent ? (
          <BlockList
            blocks={blocks}
            streaming={!isComplete}
            autonomous={autonomous}
          />
        ) : (
          <p className="text-sm text-muted-foreground italic">
            {isComplete ? "(empty response)" : "Waiting for response…"}
          </p>
        )}

        {/* Busy indicator — shown until the Result arrives. */}
        {!isComplete && (
          <div className="flex items-center gap-2 mt-2 text-[10px] text-muted-foreground">
            <Loader2 className="size-3 animate-spin" />
            <span>Agent is working&hellip;</span>
          </div>
        )}
      </div>
    </div>
  );
}
