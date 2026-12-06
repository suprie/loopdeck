import { useRef, useEffect, useState } from "react";
import { AlertTriangle, ListChecks, Loader2, Paperclip, Send, X } from "lucide-react";
import type { Attachment } from "../../types";
import {
  attachmentSrc,
  base64ToBlob,
  fileToAttachment,
  isAttachableImage,
  AttachmentError,
  MAX_ATTACHMENTS,
} from "../../lib/attachments";
import { agentReadImageAttachment } from "../../lib/tauri";
import { ChatMessageList, type ChatTranscriptProps } from "./ChatMessageList";
import { FileMentionMenu, useFileMention } from "./FileMentionMenu";
import {
  PendingInteractionCards,
  type PendingInteractionCardsProps,
} from "./PendingInteractionCards";
import { SkillMenu, useSkillDiscovery } from "./SkillMenu";
import { useChatMessageListScroll } from "./useChatMessageListScroll";

export { buildAllowRule } from "./chatUtils";
export { PermissionApprovalCard, PlanApprovalCard } from "./ApprovalCards";

export interface ChatProps extends ChatTranscriptProps, PendingInteractionCardsProps {
  /** Canonical project root path — used to resolve `@`-mention file paths in
   *  the composer's autocomplete (relative to this directory). */
  projectPath: string;
  /** Error message to show as a banner above the transcript. */
  error: string | null;
  /**
   * Called when the user sends a message from the composer.
   *
   * `attachments` are images pasted, dropped, or picked into the composer,
   * already downscaled and base64-encoded. Empty for a plain text message.
   */
  onSend: (text: string, attachments: Attachment[]) => void;
  /** Called when the user clears the error banner. */
  onClearError?: () => void;
  /** Whether the composer and Start button should be disabled. */
  disabled?: boolean;
  /**
   * Bump this value to programmatically focus the composer (e.g. after the
   * parent archives the transcript for a fresh conversation). The effect keys
   * off this nonce, so re-focusing after back-to-back "New conversation"
   * presses still fires.
   */
  focusNonce?: number;
  /**
   * Whether the NEXT message sent from the composer should run under the
   * CLI's `plan` permission mode (mirrors Claude Code's shift-tab toggle).
   * Omitted entirely (rather than defaulting) hides the toggle button — a
   * parent that doesn't wire plan mode gets the pre-existing composer as-is.
   */
  planMode?: boolean;
  /** Called when the user clicks the Plan-mode toggle button. */
  onTogglePlanMode?: () => void;
}

export function Chat({
  projectPath,
  turns,
  streamingBlocks,
  streamingResult,
  pendingUserText,
  busy,
  autonomous = false,
  retrying,
  error,
  onSend,
  onClearError,
  disabled = false,
  focusNonce,
  pendingQuestion,
  onAnswerQuestion,
  readOnly = false,
  pendingPermission,
  onAnswerPermission,
  onAlwaysAllow,
  pendingPlan,
  onAnswerPlan,
  planMode,
  onTogglePlanMode,
}: ChatProps) {
  const [draft, setDraft] = useState("");
  const inputRef = useRef<HTMLTextAreaElement>(null);

  // ── Image attachments ──
  // Staged alongside the draft and cleared together with it on send, so the
  // composer is a single unit of "what I'm about to say".
  const [attachments, setAttachments] = useState<Attachment[]>([]);
  /** Rejection reason for the last attach attempt (bad type, too big, …). */
  const [attachError, setAttachError] = useState<string | null>(null);
  /** True while a drag is over the composer, for the drop-target highlight. */
  const [dragOver, setDragOver] = useState(false);
  const fileInputRef = useRef<HTMLInputElement>(null);

  /**
   * Convert and stage image blobs, enforcing the count cap.
   *
   * Non-image items are dropped silently: a paste or drop routinely carries
   * extra flavours (an HTML rendition of a copied region, a stray text/plain)
   * that the user never thought of as attachments. Only an item that *is* an
   * image but can't be used produces a visible message.
   */
  async function addImages(blobs: Blob[]) {
    const images = blobs.filter(isAttachableImage);
    if (images.length === 0) return;

    setAttachError(null);
    const room = MAX_ATTACHMENTS - attachments.length;
    if (room <= 0) {
      setAttachError(`You can attach at most ${MAX_ATTACHMENTS} images.`);
      return;
    }
    if (images.length > room) {
      setAttachError(
        `Only the first ${room} image${room === 1 ? "" : "s"} were attached (max ${MAX_ATTACHMENTS}).`,
      );
    }

    const accepted: Attachment[] = [];
    for (const image of images.slice(0, room)) {
      try {
        accepted.push(await fileToAttachment(image));
      } catch (e) {
        setAttachError(
          e instanceof AttachmentError
            ? e.message
            : "Could not attach that image.",
        );
      }
    }
    if (accepted.length > 0) {
      setAttachments((prev) => [...prev, ...accepted]);
    }
  }

  function removeAttachment(index: number) {
    setAttachments((prev) => prev.filter((_, i) => i !== index));
    setAttachError(null);
  }

  // Tauri delivers file drops as OS-level events carrying filesystem *paths*,
  // not as webview drop events carrying bytes. We read those paths through the
  // backend rather than switching the window to webview-level HTML5 drops,
  // because the import screen's folder drop depends on the native events (see
  // ImportFlow) and a folder has no `File` equivalent to fall back on.
  useEffect(() => {
    if (readOnly) return;
    let unlisten: (() => void) | undefined;
    let cancelled = false;

    (async () => {
      try {
        const { getCurrentWindow } = await import("@tauri-apps/api/window");
        const un = await getCurrentWindow().onDragDropEvent(async (event) => {
          if (event.payload.type === "over") {
            setDragOver(true);
            return;
          }
          if (event.payload.type === "leave") {
            setDragOver(false);
            return;
          }
          setDragOver(false);
          const blobs: Blob[] = [];
          for (const path of event.payload.paths) {
            try {
              const read = await agentReadImageAttachment(path);
              // Round-trip through a Blob so dropped files go through exactly
              // the same downscale/re-encode path as pasted ones — the backend
              // hands back the file at original size.
              blobs.push(await base64ToBlob(read.data, read.media_type));
            } catch (e) {
              setAttachError(
                e instanceof Error
                  ? e.message
                  : String(e ?? "Could not read that file."),
              );
            }
          }
          if (blobs.length > 0) await addImages(blobs);
        });
        if (cancelled) un();
        else unlisten = un;
      } catch {
        // Not running under Tauri (browser dev) — drop is simply unavailable;
        // paste and the attach button still work.
      }
    })();

    return () => {
      cancelled = true;
      unlisten?.();
    };
    // `addImages` closes over `attachments` for the count cap, so the listener
    // is re-registered when the staged set changes.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [readOnly, attachments.length]);

  // ── `@`-mention autocomplete ──
  // The caret index mirrors the textarea's selectionStart so the mention hook
  // can re-parse the active `@…` token as the user types/moves. Kept in state
  // (not just a ref) because the trigger-detection effect keys off it.
  const [caret, setCaret] = useState(0);
  const mention = useFileMention({
    projectPath,
    draft,
    caret,
    textareaRef: inputRef,
    setDraft,
    setCaret,
    // Disable while parked on an approval/question, busy, read-only, etc. —
    // mirrors the composer's own `composerDisabled` gate below.
    disabled:
      disabled ||
      busy ||
      readOnly ||
      !!pendingQuestion ||
      !!pendingPermission ||
      !!pendingPlan,
  });

  // ── `/`-skill discovery ──
  // Same lifecycle pattern as the `@`-mention hook above (and shares the same
  // `draft`/`caret` state owners), but triggers on `/` and lists the project's
  // installed skills instead of files. The two are mutually exclusive at the
  // caret: a `/` span and an `@` span can't both be active at once.
  const skills = useSkillDiscovery({
    projectPath,
    draft,
    caret,
    setDraft,
    setCaret,
    disabled:
      disabled ||
      busy ||
      readOnly ||
      !!pendingQuestion ||
      !!pendingPermission ||
      !!pendingPlan,
  });

  const { scrollRef, onScroll, scrollToLatest } = useChatMessageListScroll({
    streamingBlocks,
    streamingResult,
    busy,
    turns,
  });

  // Focus the composer when the parent bumps `focusNonce` (e.g. after the
  // "New conversation" button archives the transcript). Lets the user start
  // typing their first message immediately.
  useEffect(() => {
    if (focusNonce === undefined) return;
    if (inputRef.current) inputRef.current.focus();
  }, [focusNonce]);

  /** Handle the composer send action: validate, clear, fire callback. */
  function handleSend() {
    const text = draft.trim();
    // An image with no words ("look at this") is a valid message, so the
    // guard is "nothing at all to send" rather than "no text".
    if ((!text && attachments.length === 0) || disabled || busy || readOnly) {
      return;
    }
    const staged = attachments;
    setDraft("");
    setAttachments([]);
    setAttachError(null);
    // Sending implies "show me what happens next" — re-arm stick-to-bottom so
    // the user's own bubble (rendered by the parent's optimistic insert) and
    // the upcoming assistant reply scroll into view, even if the user had
    // scrolled up to read history before hitting send.
    scrollToLatest();
    onSend(text, staged);
  }

  const hasPendingInteraction =
    !!pendingQuestion?.length || pendingPermission != null || pendingPlan != null;
  const composerDisabled = disabled || busy || readOnly || hasPendingInteraction;

  return (
    <div className="flex h-full min-h-0 flex-1 flex-col">
      {error && (
        <div className="flex items-start gap-2 mb-3 p-3 rounded-lg bg-[color-mix(in_oklab,var(--destructive)_10%,transparent)] border border-[color-mix(in_oklab,var(--destructive)_28%,transparent)] text-destructive text-xs leading-relaxed shrink-0">
          <AlertTriangle className="size-4 shrink-0 mt-0.5" />
          <span className="break-words flex-1">{error}</span>
          {onClearError && (
            <button
              onClick={onClearError}
              className="shrink-0 text-[10px] font-medium opacity-60 hover:opacity-100 transition-opacity"
            >
              Dismiss
            </button>
          )}
        </div>
      )}

      <ChatMessageList
        turns={turns}
        streamingBlocks={streamingBlocks}
        streamingResult={streamingResult}
        pendingUserText={pendingUserText}
        busy={busy}
        autonomous={autonomous}
        retrying={retrying}
        readOnly={readOnly}
        scrollRef={scrollRef}
        onScroll={onScroll}
        onRetrySend={disabled ? undefined : onSend}
      />

      {hasPendingInteraction && (
        <PendingInteractionCards
          pendingQuestion={pendingQuestion}
          onAnswerQuestion={onAnswerQuestion}
          pendingPermission={pendingPermission}
          onAnswerPermission={onAnswerPermission}
          onAlwaysAllow={onAlwaysAllow}
          pendingPlan={pendingPlan}
          onAnswerPlan={onAnswerPlan}
          disabled={disabled}
        />
      )}

      {/* Disabled while a question or approval is pending (the agent is parked
          waiting on the answer/verdict, not free-form input), or in read-only
          mode (viewing an archived conversation). */}
      <div className="pt-3 mt-3 border-t border-border shrink-0">
        {readOnly ? (
          <div className="text-[11px] text-muted-foreground italic text-center py-2">
            Read-only — this is a past conversation. Start a new one to send
            messages.
          </div>
        ) : (
          <div
            className={
              dragOver
                ? "rounded-md ring-2 ring-primary/60 ring-offset-2 ring-offset-background transition"
                : undefined
            }
          >
            {/* ── Staged attachments ──
                Thumbnails of what will be sent with the next message. Sits
                above the input row so it reads as part of the draft, and
                disappears with it on send. */}
            {attachments.length > 0 && (
              <div className="flex flex-wrap gap-2 pb-2">
                {attachments.map((attachment, i) => (
                  <div
                    key={i}
                    className="group relative size-14 shrink-0 overflow-hidden rounded-md border border-border bg-muted"
                  >
                    <img
                      src={attachmentSrc(attachment)}
                      alt={`Attachment ${i + 1}`}
                      className="size-full object-cover"
                    />
                    <button
                      type="button"
                      onClick={() => removeAttachment(i)}
                      title="Remove attachment"
                      className="absolute right-0.5 top-0.5 inline-flex size-4 items-center justify-center rounded-full bg-background/85 text-muted-foreground opacity-0 transition group-hover:opacity-100 hover:text-foreground"
                    >
                      <X className="size-3" />
                    </button>
                  </div>
                ))}
              </div>
            )}

            {/* Attach failures are shown here, not in the transcript's error
                banner — nothing was sent, so this is composer feedback. */}
            {attachError && (
              <div className="flex items-start gap-1.5 pb-2 text-[11px] text-destructive">
                <AlertTriangle className="mt-px size-3 shrink-0" />
                <span className="flex-1">{attachError}</span>
                <button
                  onClick={() => setAttachError(null)}
                  className="shrink-0 opacity-60 transition-opacity hover:opacity-100"
                >
                  Dismiss
                </button>
              </div>
            )}

            <div className="relative flex items-end gap-2">
              {/* `@`-mention popup — anchored to the textarea caret. Rendered as
                a child of this `relative` row so the caret-local coordinates
                from caretCoords (whose origin is the textarea's top-left, which
                coincides with this row's top-left) line up directly. The popup
                is absolute-positioned so it doesn't disturb the flex layout. */}
              <FileMentionMenu
                open={mention.open}
                items={mention.items}
                loading={mention.loading}
                selectedIndex={mention.selectedIndex}
                position={mention.position}
                onHover={mention.setSelectedIndex}
                onPick={mention.pick}
              />
              {/* `/`-skill discovery popup — same anchoring as the `@`-mention
                popup above. The two never open at the same caret at once. */}
              <SkillMenu
                open={skills.open}
                items={skills.items}
                loading={skills.loading}
                selectedIndex={skills.selectedIndex}
                onHover={skills.setSelectedIndex}
                onPick={skills.pick}
              />
              {onTogglePlanMode && (
                <button
                  type="button"
                  onClick={onTogglePlanMode}
                  disabled={composerDisabled}
                  title={
                    planMode
                      ? "Plan mode is ON — the next message runs read-only until you approve the agent's plan. Click to turn off."
                      : "Plan mode — have the agent propose a plan and wait for your approval before it edits anything."
                  }
                  className={`inline-flex items-center justify-center size-9 shrink-0 rounded-md border transition disabled:opacity-50 disabled:cursor-not-allowed ${
                    planMode
                      ? "bg-primary/15 border-primary/40 text-primary"
                      : "bg-muted border-border text-muted-foreground hover:bg-accent hover:text-foreground"
                  }`}
                >
                  <ListChecks className="size-4" />
                </button>
              )}
              {/* A plain hidden file input rather than the Tauri dialog plugin:
                the dialog returns a path, which would then need a backend read
                to get bytes, while the input hands us a `File` directly. */}
              <input
                ref={fileInputRef}
                type="file"
                accept="image/png,image/jpeg,image/gif,image/webp"
                multiple
                hidden
                onChange={(e) => {
                  void addImages(Array.from(e.target.files ?? []));
                  // Reset so picking the same file twice in a row still fires.
                  e.target.value = "";
                }}
              />
              <button
                type="button"
                onClick={() => fileInputRef.current?.click()}
                disabled={composerDisabled}
                title="Attach an image — you can also paste or drag one in"
                className="inline-flex size-9 shrink-0 items-center justify-center rounded-md border border-border bg-muted text-muted-foreground transition hover:bg-accent hover:text-foreground disabled:cursor-not-allowed disabled:opacity-50"
              >
                <Paperclip className="size-4" />
              </button>
              <textarea
                ref={inputRef}
                value={draft}
                onChange={(e) => {
                  setDraft(e.target.value);
                  setCaret(e.target.selectionStart);
                }}
                onPaste={(e) => {
                  const files = Array.from(e.clipboardData.files);
                  // Only swallow the paste when it actually carried an image;
                  // otherwise let the normal text paste through untouched.
                  if (files.some(isAttachableImage)) {
                    e.preventDefault();
                    void addImages(files);
                  }
                }}
                onKeyUp={(e) => setCaret(e.currentTarget.selectionStart)}
                onClick={(e) => setCaret(e.currentTarget.selectionStart)}
                onSelect={(e) =>
                  setCaret((e.target as HTMLTextAreaElement).selectionStart)
                }
                onKeyDown={(e) => {
                  // Mention/skill nav consume the key first (arrows, Enter, Esc,
                  // Tab). Only when neither does (returns false) do we fall
                  // through to the normal Enter-to-send — so an open popup's
                  // Enter inserts the selection instead of sending the message.
                  if (mention.onKeyDown(e)) return;
                  if (skills.onKeyDown(e)) return;
                  if (e.key === "Enter" && !e.shiftKey) {
                    e.preventDefault();
                    handleSend();
                  }
                }}
                placeholder={
                  planMode
                    ? "Describe what you want planned… (the agent will propose a plan for your approval before editing anything)"
                    : turns.length === 0
                      ? "Start a new conversation… (Enter to send, Shift+Enter for newline, @ for files, / for skills)"
                      : "Send a follow-up message… (Enter to send, Shift+Enter for newline, @ for files, / for skills)"
                }
                rows={2}
                disabled={composerDisabled}
                onBlur={() => {
                  mention.close();
                  skills.close();
                }}
                className="flex-1 resize-none rounded-md border border-border bg-input px-3 py-2 text-sm text-foreground placeholder:text-muted-foreground focus:outline-none focus:ring-1 focus:ring-primary disabled:opacity-50"
              />
              <button
                onClick={handleSend}
                disabled={
                  composerDisabled ||
                  (!draft.trim() && attachments.length === 0)
                }
                className="inline-flex items-center justify-center size-9 shrink-0 rounded-md bg-primary text-primary-foreground hover:opacity-90 transition disabled:opacity-50 disabled:cursor-not-allowed"
                title="Send message"
              >
                {busy ? (
                  <Loader2 className="size-4 animate-spin" />
                ) : (
                  <Send className="size-4" />
                )}
              </button>
            </div>
          </div>
        )}
      </div>
    </div>
  );
}
