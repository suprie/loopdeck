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
  turns: ConversationTurn[];
  streamingBlocks: ContentBlock[] | null;
  streamingResult: (ClaudeEvent & { type: "result" }) | null;
  pendingUserText: string | null;
  busy: boolean;
  autonomous?: boolean;
  retrying: {
    attempt: number;
    maxAttempts: number;
    backoffMs: number;
    error: string;
  } | null;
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

      {isStreaming && (
        <StreamingBubble
          blocks={streamingBlocks ?? []}
          result={streamingResult}
          autonomous={autonomous}
        />
      )}

      {busy && !isStreaming && (
        <div className="flex items-center gap-2 text-xs text-muted-foreground pl-1">
          <Loader2 className="size-3.5 animate-spin" />
          <span>Agent is working&hellip;</span>
        </div>
      )}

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

function TurnBubble({
  turn,
  onRetryOverload,
  autonomous = false,
}: {
  turn: ConversationTurn;
  onRetryOverload?: () => void;
  autonomous?: boolean;
}) {
  const isUser = turn.role === "user";
  const isError = turn.is_error ?? false;
  const isOverload = isError && isOverloadError(turn.text);

  return (
    <div className={`flex gap-2.5 ${isUser ? "flex-row-reverse" : ""}`}>
      <div
        className={`size-7 shrink-0 rounded-full grid place-items-center ${
          isUser
            ? "bg-muted text-muted-foreground"
            : "bg-[color-mix(in_oklab,var(--primary)_18%,transparent)] text-[var(--primary)]"
        }`}
      >
        {isUser ? <User className="size-3.5" /> : <Bot className="size-3.5" />}
      </div>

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

        {isOverload && onRetryOverload && (
          <OverloadBanner onRetry={onRetryOverload} />
        )}

        {isUser ? (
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

function ToolList({ tools }: { tools: ToolCall[] }) {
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

function BlockList({
  blocks,
  streaming = false,
  autonomous = false,
}: {
  blocks: ContentBlock[];
  streaming?: boolean;
  autonomous?: boolean;
}) {
  const displayBlocks = coalesceContentBlocks(blocks);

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

function StreamingBubble({
  blocks,
  result,
  autonomous = false,
}: {
  blocks: ContentBlock[];
  result: (ClaudeEvent & { type: "result" }) | null;
  autonomous?: boolean;
}) {
  const isComplete = result !== null;
  const isError = result?.is_error ?? false;
  const isOverload = isError && isOverloadError(result?.result);
  const hasContent = blocks.length > 0;

  return (
    <div className="flex gap-2.5">
      <div className="size-7 shrink-0 rounded-full grid place-items-center bg-[color-mix(in_oklab,var(--primary)_18%,transparent)] text-[var(--primary)]">
        {isComplete ? (
          <Bot className="size-3.5" />
        ) : (
          <Loader2 className="size-3.5 animate-spin" />
        )}
      </div>

      <div
        className={`min-w-0 max-w-[85%] rounded-lg px-3.5 py-2.5 ${
          isOverload
            ? "bg-amber-500/5 border border-amber-500/30 text-foreground"
            : isError
              ? "bg-[color-mix(in_oklab,var(--destructive)_10%,transparent)] border border-[color-mix(in_oklab,var(--destructive)_28%,transparent)] text-foreground"
              : "bg-card border border-border text-foreground"
        }`}
      >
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
