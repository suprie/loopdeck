import { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import { listExternalSessions, readExternalSession } from "../../lib/tauri";
import { relativeTime } from "../../lib/time";
import type { ExternalSession, ExternalSessionTool } from "../../types";
import { Button } from "../ui/button";
import { Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle, DialogTrigger } from "../ui/dialog";

const TOOL_LABEL: Record<ExternalSessionTool, string> = {
  claude: "Claude Code",
  codex: "Codex CLI",
};

type RequestState<T> =
  | { status: "loading" }
  | { status: "error" }
  | { status: "ready"; data: T };

function useSessionRequest<T>(load: () => Promise<T>) {
  const [state, setState] = useState<RequestState<T>>({ status: "loading" });
  const [attempt, setAttempt] = useState(0);

  useEffect(() => {
    let current = true;
    void load().then(
      (data) => {
        if (current) setState({ status: "ready", data });
      },
      () => {
        if (current) setState({ status: "error" });
      },
    );
    return () => {
      current = false;
    };
  }, [load, attempt]);

  function retry() {
    setState({ status: "loading" });
    setAttempt((value) => value + 1);
  }

  return { state, retry };
}

export function ExternalSessionsDialog({ projectPath }: { projectPath: string }) {
  const [open, setOpen] = useState(false);

  return (
    <Dialog open={open} onOpenChange={setOpen}>
      <DialogTrigger asChild>
        <Button type="button" variant="outline" size="sm">
          External sessions
        </Button>
      </DialogTrigger>
      <DialogContent className="flex h-[min(36rem,85vh)] w-[calc(100%-2rem)] max-w-2xl flex-col gap-0 p-0 motion-reduce:animate-none">
        <DialogHeader className="shrink-0 border-b border-border px-5 py-4 pr-12 text-left sm:pl-6">
          <DialogTitle>External sessions</DialogTitle>
          <DialogDescription>Read-only transcripts from Claude Code and Codex CLI.</DialogDescription>
        </DialogHeader>
        {open && <ExternalSessionBrowser key={projectPath} projectPath={projectPath} />}
      </DialogContent>
    </Dialog>
  );
}

function ExternalSessionBrowser({ projectPath }: { projectPath: string }) {
  const load = useCallback(() => listExternalSessions(projectPath), [projectPath]);
  const { state, retry } = useSessionRequest(load);
  const [selected, setSelected] = useState<ExternalSession | null>(null);
  const lastSessionButton = useRef<HTMLButtonElement>(null);
  const backButton = useRef<HTMLButtonElement>(null);

  useLayoutEffect(() => {
    if (selected) backButton.current?.focus();
    else lastSessionButton.current?.focus();
  }, [selected]);

  return (
    <>
      <div hidden={selected !== null} className="min-h-0 flex-1 overflow-y-auto px-5 sm:px-6">
        {state.status === "loading" && (
          <p role="status" className="py-4 text-sm text-muted-foreground">Finding external sessions…</p>
        )}
        {state.status === "error" && (
          <RequestError message="Could not list external sessions." onRetry={retry} />
        )}
        {state.status === "ready" && (
          state.data.length === 0 ? (
            <p role="status" className="py-4 text-sm text-muted-foreground">
              No external sessions for this project in the last 30 days.
            </p>
          ) : (
            <ul className="divide-y divide-border py-2">
              {state.data.map((session) => (
                <li key={JSON.stringify([session.tool, session.id])}>
                  <button
                    type="button"
                    onClick={(event) => {
                      lastSessionButton.current = event.currentTarget;
                      setSelected(session);
                    }}
                    className="block min-h-11 w-full cursor-pointer rounded-md px-2 py-2.5 text-left hover:bg-accent active:bg-accent/70 focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-inset focus-visible:ring-ring"
                  >
                    <span className="block break-words text-sm font-medium">{session.title}</span>
                    <span className="mt-0.5 flex flex-wrap items-baseline gap-x-2 text-xs text-muted-foreground">
                      <span>{TOOL_LABEL[session.tool]}</span>
                      <time dateTime={session.updated_at} title={session.updated_at}>
                        {relativeTime(session.updated_at)}
                      </time>
                    </span>
                  </button>
                </li>
              ))}
            </ul>
          )
        )}
      </div>
      {selected && (
        <>
          <div className="shrink-0 border-b border-border px-5 py-2 sm:px-6">
            <Button type="button" size="sm" variant="ghost" ref={backButton} onClick={() => setSelected(null)}>
              Back to sessions
            </Button>
          </div>
          <ExternalTranscript projectPath={projectPath} session={selected} />
        </>
      )}
    </>
  );
}

function ExternalTranscript({ projectPath, session }: { projectPath: string; session: ExternalSession }) {
  const { id, tool } = session;
  const load = useCallback(() => readExternalSession(projectPath, tool, id), [projectPath, tool, id]);
  const { state, retry } = useSessionRequest(load);

  return (
    <article
      aria-label="Session transcript"
      tabIndex={0}
      className="min-h-0 flex-1 overflow-y-auto px-5 py-4 focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-inset focus-visible:ring-ring sm:px-6"
    >
      <h3 className="break-words text-sm font-semibold">{session.title}</h3>
      <p className="mt-1 text-xs text-muted-foreground">{TOOL_LABEL[tool]}</p>
      {state.status === "loading" && (
        <p role="status" className="py-4 text-sm text-muted-foreground">Loading transcript…</p>
      )}
      {state.status === "error" && <RequestError message="Could not read this transcript." onRetry={retry} />}
      {state.status === "ready" && (
        state.data.length === 0 ? (
          <p role="status" className="py-4 text-sm text-muted-foreground">No text messages in this session.</p>
        ) : (
          <ol className="mt-4 divide-y divide-border border-t border-border">
            {state.data.map((message, index) => (
              <li key={index} className="py-3">
                <p className="mb-1 text-xs font-semibold">{message.role === "user" ? "User" : "Assistant"}</p>
                <div className="whitespace-pre-wrap [overflow-wrap:anywhere] text-sm leading-relaxed">
                  {message.text}
                </div>
              </li>
            ))}
          </ol>
        )
      )}
    </article>
  );
}

function RequestError({ message, onRetry }: { message: string; onRetry: () => void }) {
  return (
    <div className="flex flex-wrap items-center gap-x-3 gap-y-2 py-3 text-sm">
      <p role="alert">{message}</p>
      <Button type="button" variant="outline" size="sm" onClick={onRetry}>Try again</Button>
    </div>
  );
}
