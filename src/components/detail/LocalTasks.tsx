import { useCallback, useEffect, useRef, useState } from "react";
import { Button } from "../ui/button";
import { AskUserQuestionCard } from "./AskUserQuestionCard";
import * as api from "../../lib/tauri";
import type { LocalTaskAttempt, LocalTaskDiff, LocalTaskView } from "../../types";

const statusLabels = {
  running: "Running",
  stopped: "Stopped",
  checks_need_attention: "Checks need attention",
  ready: "Ready for review",
  no_changes: "No changes",
} satisfies Record<LocalTaskAttempt["status"], string>;

function messageFrom(error: unknown, fallback: string): string {
  if (typeof error === "string") return error;
  if (error && typeof error === "object" && "message" in error && typeof error.message === "string") {
    return error.message;
  }
  return fallback;
}

export function LocalTasks({ path }: { path: string }) {
  const [tasks, setTasks] = useState<LocalTaskView[]>([]);
  const [prompt, setPrompt] = useState("");
  const [check, setCheck] = useState("");
  const [launching, setLaunching] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [refreshError, setRefreshError] = useState<string | null>(null);
  const launched = useRef(false);
  const sequence = useRef(0);

  const refresh = useCallback(async () => {
    const request = ++sequence.current;
    try {
      const tasks = await api.listLocalTasks(path);
      if (request !== sequence.current) return;
      setTasks(tasks);
      setRefreshError(null);
    } catch (error) {
      if (request === sequence.current) {
        setRefreshError(messageFrom(error, "Could not read saved tasks."));
      }
    }
  }, [path]);

  useEffect(() => {
    void refresh();
    return () => { sequence.current++; };
  }, [refresh]);

  const running = tasks.some(({ task }) => task.attempts[task.attempts.length - 1]?.status === "running");
  useEffect(() => {
    if (!running) return;
    const timer = window.setInterval(() => void refresh(), 2500);
    return () => window.clearInterval(timer);
  }, [refresh, running]);

  async function launch(event: React.FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (launched.current || !prompt.trim()) return;
    launched.current = true;
    setLaunching(true);
    setError(null);
    try {
      await api.launchLocalTask(path, prompt.trim(), check.trim() || undefined);
      setPrompt("");
      setCheck("");
      await refresh();
    } catch (error) {
      setError(messageFrom(error, "Could not start the task."));
    } finally {
      launched.current = false;
      setLaunching(false);
    }
  }

  return (
    <section className="mb-4 space-y-4 rounded-xl border border-border bg-card p-4" aria-label="Codex tasks">
      <form className="space-y-3" onSubmit={(event) => void launch(event)}>
        <div className="space-y-1.5">
          <label className="text-sm font-semibold" htmlFor="local-task-prompt">New Codex task</label>
          <textarea
            id="local-task-prompt"
            className="block w-full resize-y rounded-md border border-input bg-background px-3 py-2 text-sm focus-visible:outline-2 focus-visible:outline-ring"
            rows={2}
            maxLength={16000}
            value={prompt}
            onChange={(event) => setPrompt(event.target.value)}
            placeholder="Describe a change to make in this repository"
          />
        </div>
        <details className="text-xs">
          <summary className="w-fit cursor-pointer text-muted-foreground">Add a check command</summary>
          <label className="mt-2 block" htmlFor="local-task-check">Command to run in the worktree</label>
          <input
            id="local-task-check"
            className="mt-1 w-full rounded-md border border-input bg-background px-3 py-2 font-mono focus-visible:outline-2 focus-visible:outline-ring"
            maxLength={4096}
            value={check}
            onChange={(event) => setCheck(event.target.value)}
            placeholder="npm test"
          />
        </details>
        <Button size="sm" type="submit" disabled={launching || !prompt.trim()}>
          {launching ? "Starting…" : "Start task"}
        </Button>
        {error && <p role="alert" className="break-words text-xs text-destructive">{error}</p>}
      </form>
      {refreshError && (
        <div className="flex flex-wrap items-center gap-2 text-xs">
          <p role="alert" className="break-words text-destructive">{refreshError}</p>
          <Button variant="outline" size="sm" onClick={() => void refresh()}>Refresh</Button>
        </div>
      )}
      {tasks.map((view) => (
        <TaskCard key={view.task.id} path={path} view={view} refresh={refresh} />
      ))}
    </section>
  );
}

function TaskCard({ path, view, refresh }: {
  path: string;
  view: LocalTaskView;
  refresh: () => Promise<void>;
}) {
  const { task, question, retained_files: retainedFiles } = view;
  const attempt = task.attempts[task.attempts.length - 1];
  const latest = attempt.activity[attempt.activity.length - 1];
  const [diff, setDiff] = useState<(LocalTaskDiff & { attemptId: string }) | null>(null);
  const [pending, setPending] = useState(false);
  const [error, setError] = useState<string | null>(null);

  async function act(action: () => Promise<void>) {
    setPending(true);
    setError(null);
    try {
      await action();
      await refresh();
    } catch (error) {
      setError(messageFrom(error, "Could not update this task."));
    } finally {
      setPending(false);
    }
  }

  return (
    <article className="min-w-0 space-y-2 border-t border-border pt-3 text-xs">
      <p className="font-medium">{question ? "Needs input" : statusLabels[attempt.status]}</p>
      <p className="whitespace-pre-wrap break-words text-sm">{task.prompt}</p>
      {attempt.status === "running" && latest && (
        <p className="text-muted-foreground">
          {latest.message} · <time dateTime={latest.at}>{new Date(latest.at).toLocaleTimeString()}</time>
        </p>
      )}
      {attempt.reason && <p className="break-words text-destructive">{attempt.reason}</p>}
      {attempt.status === "no_changes" && <p className="text-muted-foreground">Codex finished without changing the repository.</p>}
      {attempt.status === "ready" && (
        <p className="text-muted-foreground">{task.check ? "Configured check passed" : "No checks configured"}</p>
      )}
      {task.check && (
        <p className="break-words text-muted-foreground">Check command <code>{task.check.join(" ")}</code></p>
      )}
      {question && (
        <AskUserQuestionCard
          key={question.request_id}
          disabled={pending}
          questions={question.questions}
          onSubmit={(answers) => void act(() => api.answerLocalTask(task.id, question.request_id, answers))}
        />
      )}
      {attempt.summary && (
        <details>
          <summary className="w-fit cursor-pointer">Codex summary</summary>
          <p className="mt-1 whitespace-pre-wrap break-words text-muted-foreground">{attempt.summary}</p>
        </details>
      )}
      {attempt.check_output?.trim() && (
        <details>
          <summary className="w-fit cursor-pointer">Check output</summary>
          <pre className="mt-2 max-h-64 overflow-auto rounded-md bg-muted p-2">{attempt.check_output.trim()}</pre>
        </details>
      )}
      {attempt.status !== "running" && (
        <details>
          <summary className="w-fit cursor-pointer">{retainedFiles?.length ? "Retained worktree files" : "Worktree path"}</summary>
          <p className="mt-1 break-all font-mono text-muted-foreground">{task.worktree}</p>
          {!!retainedFiles?.length && (
            <ul className="mt-1 space-y-1 font-mono">
              {retainedFiles.map((file) => <li className="break-all" key={file.path}>{file.status} {file.path}</li>)}
            </ul>
          )}
        </details>
      )}
      <details>
        <summary className="w-fit cursor-pointer">Attempt history</summary>
        <ol className="mt-2 space-y-2">
          {task.attempts.slice().reverse().map((entry) => (
            <li key={entry.id}>
              <p className="font-medium">{statusLabels[entry.status]}</p>
              {entry.reason && <p className="break-words">{entry.reason}</p>}
              <ul className="mt-1 space-y-1 text-muted-foreground">
                {entry.activity.map((item, index) => (
                  <li key={index}>
                    <time dateTime={item.at}>{new Date(item.at).toLocaleString()}</time> · {item.message}
                  </li>
                ))}
              </ul>
            </li>
          ))}
        </ol>
      </details>
      <div className="flex flex-wrap gap-2">
        {attempt.status === "running" && (
          <Button variant="outline" size="sm" disabled={pending} onClick={() => void act(() => api.stopLocalTask(task.id))}>Stop</Button>
        )}
        {attempt.status === "stopped" && attempt.session_id && !attempt.model_completed && (
          <Button size="sm" disabled={pending} onClick={() => void act(() => api.retryLocalTask(path, task.id, true))}>
            Resume Codex session
          </Button>
        )}
        {(attempt.status === "stopped" || attempt.status === "checks_need_attention") && (
          <Button variant="outline" size="sm" disabled={pending} onClick={() => void act(() => api.retryLocalTask(path, task.id))}>
            {attempt.model_completed ? "Recheck saved work" : "Start new Codex session"}
          </Button>
        )}
        {attempt.tree && (
          <Button variant="outline" size="sm" disabled={pending} onClick={() => {
            if (diff?.attemptId === attempt.id) {
              setDiff(null);
              return;
            }
            void act(async () => setDiff({ ...await api.localTaskDiff(path, task.id), attemptId: attempt.id }));
          }}>
            {diff?.attemptId === attempt.id ? "Hide saved diff" : "Review saved diff"}
          </Button>
        )}
      </div>
      {error && <p role="alert" className="break-words text-destructive">{error}</p>}
      {diff?.attemptId === attempt.id && (
        <div className="space-y-1">
          <pre className="max-h-96 overflow-auto rounded-md bg-muted p-3" tabIndex={0} aria-label="Saved diff">{diff.patch}</pre>
          {diff.truncated && <p className="text-muted-foreground">Preview limited to 64 KB. The full change is available in the worktree.</p>}
        </div>
      )}
    </article>
  );
}
