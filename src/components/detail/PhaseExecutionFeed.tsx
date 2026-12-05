import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { ArrowDown, Loader2 } from "lucide-react";
import { getPhaseActivity } from "../../lib/tauri";
import type { RunPhase } from "../../types";
import type { RunEvent } from "../../types/runEvent";

interface Props {
  projectPath: string;
  runId: string;
  phase: RunPhase;
  title: string;
}

export function PhaseExecutionFeed({ projectPath, runId, phase, title }: Props) {
  const [selection, setSelection] = useState<{ attempt: number; latestAtSelection: number } | null>(null);
  const selectedAttempt = selection?.latestAtSelection === phase.attempt ? selection.attempt : null;
  const attempt = selectedAttempt ?? phase.attempt;
  const latest = attempt === phase.attempt;
  const live = latest && phase.status === "running";

  return (
    <section className="mt-3 rounded-md border border-border bg-background">
      <header className="flex flex-wrap items-center gap-2 border-b border-border px-3 py-2">
        <div className="min-w-0 flex-1">
          <h3 className="text-xs font-semibold">Execution feed</h3>
          <p className="break-words text-xs text-muted-foreground">{title}</p>
        </div>
        {live && <span className="flex items-center gap-1 text-xs"><Loader2 size={12} className="motion-safe:animate-spin" /> Live</span>}
        {phase.attempt > 0 && (
          <select
            aria-label="Execution attempt"
            className="max-w-full rounded border border-border bg-background p-1.5 text-xs"
            value={selectedAttempt ?? "latest"}
            onChange={(event) => setSelection(event.target.value === "latest" ? null : {
              attempt: Number(event.target.value),
              latestAtSelection: phase.attempt,
            })}
          >
            <option value="latest">Latest attempt ({phase.attempt})</option>
            {Array.from({ length: phase.attempt - 1 }, (_, index) => index + 1).reverse().map((number) => (
              <option key={number} value={number}>Attempt {number}</option>
            ))}
          </select>
        )}
      </header>
      {latest && phase.park_payload && (
        <p className="whitespace-pre-wrap break-words border-b border-border px-3 py-2 text-xs text-[var(--warning)]">
          {phase.park_payload.startsWith("__QUESTIONS__") ? "This attempt paused for a response." : phase.park_payload}
        </p>
      )}
      {attempt > 0 ? (
        <AttemptFeed key={attempt} projectPath={projectPath} runId={runId} executionId={phase.execution_id} attempt={attempt} live={live} />
      ) : (
        <p className="px-3 py-4 text-xs text-muted-foreground">This phase hasn’t started.</p>
      )}
    </section>
  );
}

function AttemptFeed({ projectPath, runId, executionId, attempt, live }: {
  projectPath: string;
  runId: string;
  executionId: string;
  attempt: number;
  live: boolean;
}) {
  const [events, setEvents] = useState<RunEvent[]>([]);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const [following, setFollowing] = useState(true);
  const [reload, setReload] = useState(0);
  const offset = useRef(0);
  const scroller = useRef<HTMLDivElement>(null);

  useEffect(() => {
    let disposed = false;
    let timer: ReturnType<typeof setTimeout>;
    async function load() {
      try {
        const page = await getPhaseActivity(projectPath, runId, executionId, attempt, offset.current);
        if (disposed) return;
        if (page.events.length > 0) setEvents((previous) => [...previous, ...page.events]);
        offset.current = page.next_offset;
        setLoading(false);
        setError(null);
        if (page.has_more || live) timer = setTimeout(load, page.has_more ? 0 : 700);
      } catch (cause) {
        if (disposed) return;
        setLoading(false);
        setError((cause as { message?: string }).message ?? String(cause));
        if (live) timer = setTimeout(load, 1500);
      }
    }
    void load();
    return () => {
      disposed = true;
      clearTimeout(timer);
    };
  }, [attempt, executionId, live, projectPath, reload, runId]);

  useLayoutEffect(() => {
    if (following && scroller.current) {
      scroller.current.scrollTop = scroller.current.scrollHeight;
    }
  }, [events, following]);

  const rows = activityRows(events);
  return (
    <>
      {error && (
        <div role="alert" className="px-3 py-2 text-xs text-destructive">
          Activity couldn’t be loaded. {error}{" "}
          <button type="button" className="font-medium underline" onClick={() => setReload((count) => count + 1)}>Try again</button>
        </div>
      )}
      {rows.length === 0 && !error && (
        <p className="px-3 py-4 text-xs text-muted-foreground">
          {loading ? "Loading activity…" : live ? "Waiting for agent activity…" : "No detailed activity was recorded for this attempt."}
        </p>
      )}
      {rows.length > 0 && (
        <div
          ref={scroller}
          tabIndex={0}
          aria-label="Phase activity"
          className="max-h-[26rem] min-h-0 overflow-y-auto focus-visible:outline focus-visible:outline-ring"
          onScroll={(event) => {
            const element = event.currentTarget;
            if (element.scrollHeight - element.scrollTop - element.clientHeight > 32) setFollowing(false);
          }}
        >
          <ol className="divide-y divide-border">
            {rows.map(({ id, label, text, failed }) => (
              <li key={id} className="px-3 py-2 text-xs">
                <div className={failed ? "font-semibold text-destructive" : "font-medium text-muted-foreground"}>{label}</div>
                {text && <pre className="mt-1 whitespace-pre-wrap break-words font-mono text-xs leading-relaxed">{text}</pre>}
              </li>
            ))}
          </ol>
        </div>
      )}
      {!following && live && (
        <button type="button" className="flex w-full items-center justify-center gap-1 border-t border-border p-2 text-xs font-medium text-primary hover:bg-muted" onClick={() => setFollowing(true)}>
          <ArrowDown size={12} /> Jump to live
        </button>
      )}
    </>
  );
}

function activityRows(events: RunEvent[]) {
  const rows: { id: string; label: string; text?: string | null; failed?: boolean }[] = [];
  const toolNames = new Map<string, string>();
  for (const { event_id: id, payload } of events) {
    switch (payload.type) {
      case "started":
        rows.push({ id, label: "Agent session started" });
        break;
      case "content": {
        if (payload.kind !== "text") break;
        const last = rows[rows.length - 1];
        if (last?.label === "Agent") last.text += payload.text;
        else rows.push({ id, label: "Agent", text: payload.text });
        break;
      }
      case "tool":
        if (payload.tool_call_id) toolNames.set(payload.tool_call_id, payload.name);
        rows.push({ id, label: payload.name, text: formatToolInput(payload.input_redacted) });
        break;
      case "tool_result": {
        const name = (payload.tool_call_id && toolNames.get(payload.tool_call_id)) || "Tool";
        const label = `${name} ${payload.failed ? "failed" : "result"}`;
        const exit = payload.exit_code === null ? "" : ` · exit ${payload.exit_code}`;
        rows.push({ id, label: label + exit, text: payload.output_redacted, failed: payload.failed });
        break;
      }
      case "decision":
        rows.push({ id, label: `${payload.kind.replace("_", " ")} · ${payload.state}`, text: payload.summary });
        break;
      case "retrying":
        rows.push({ id, label: `Provider retry ${payload.attempt}/${payload.max_attempts}`, text: payload.error_redacted });
        break;
      case "terminal":
        rows.push({ id, label: id.endsWith(":phase-stop") ? "Phase stopped" : `Agent turn · ${payload.outcome}`, text: payload.message_redacted, failed: payload.outcome !== "completed" });
        break;
    }
  }
  return rows;
}

function formatToolInput(value: string) {
  try {
    const input = JSON.parse(value);
    if (typeof input?.command === "string" && typeof input?.cwd === "string") {
      return `$ ${input.command}\n${input.cwd}`;
    }
    if (typeof input?.command === "string") return `$ ${input.command}`;
    return JSON.stringify(input, null, 2);
  } catch {
    return value;
  }
}
