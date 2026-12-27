import { useState } from "react";
import { taskErrorMessage, useProjectTasks } from "../../hooks/useProjectTasks";
import { Button } from "../ui/button";
import { TaskAttempt } from "./TaskAttempt";
import * as api from "../../lib/tauri";

export function LocalTasks({ path }: { path: string }) {
  const { list, loadError, editError, saving, refresh, mutate } = useProjectTasks(path);
  const [prompt, setPrompt] = useState("");
  const [check, setCheck] = useState("");
  const started = list?.tasks.filter(({ task }) => task.attempts.length > 0) ?? [];

  async function launch(event: React.FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (!prompt.trim()) return;
    await mutate(async () => {
      const id = await api.saveLocalTask(path, prompt.trim(), check.trim() || undefined);
      setPrompt("");
      setCheck("");
      try {
        await api.startLocalTask(path, id);
      } catch (error) {
        throw `${taskErrorMessage(error, "Could not start the task.")} The task is saved on the Board.`;
      }
    });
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
        <Button size="sm" type="submit" disabled={saving || !prompt.trim()}>
          {saving ? "Starting…" : "Start task"}
        </Button>
        {editError && <p role="alert" className="break-words text-xs text-destructive">{editError}</p>}
      </form>
      {loadError && (
        <div className="flex flex-wrap items-center gap-2 text-xs">
          <p role="alert" className="break-words text-destructive">{loadError}</p>
          <Button variant="outline" size="sm" onClick={() => void refresh()}>Refresh</Button>
        </div>
      )}
      {started.map((view) => (
        <article key={view.task.id} className="space-y-2 border-t border-border pt-3">
          <p className="whitespace-pre-wrap break-words text-sm">{view.task.prompt}</p>
          <TaskAttempt path={path} view={view} refresh={refresh} />
        </article>
      ))}
    </section>
  );
}
