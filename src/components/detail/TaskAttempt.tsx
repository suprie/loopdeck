import { useState } from "react";
import { Button } from "../ui/button";
import { AskUserQuestionCard } from "./AskUserQuestionCard";
import * as api from "../../lib/tauri";
import { taskErrorMessage } from "../../hooks/useProjectTasks";
import type { LocalTaskAttempt, LocalTaskDiff, LocalTaskView } from "../../types";

export const statusLabels = {
  running: "Running",
  stopped: "Stopped",
  checks_need_attention: "Checks need attention",
  ready: "Ready for review",
  no_changes: "No changes",
} satisfies Record<LocalTaskAttempt["status"], string>;

export function TaskAttempt({ path, view, refresh }: {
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
      setError(taskErrorMessage(error, "Could not update this task."));
    } finally {
      setPending(false);
    }
  }

  return (
    <div className="min-w-0 space-y-2 text-xs">
      <p className="font-medium">{question ? "Needs input" : statusLabels[attempt.status]}</p>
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
    </div>
  );
}
