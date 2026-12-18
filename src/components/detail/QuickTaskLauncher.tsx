import { useId, useState, type FormEvent } from "react";
import { launchQuickTask } from "../../lib/tauri";
import { Button } from "../ui/button";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
  DialogTrigger,
} from "../ui/dialog";
import { Label } from "../ui/label";
import { Textarea } from "../ui/textarea";
import { describeError } from "./AgentPanel";

export function QuickTaskLauncher({
  projectPath,
  onStarted,
}: {
  projectPath: string;
  onStarted: (projectPath: string) => void;
}) {
  const [open, setOpen] = useState(false);
  const [prompt, setPrompt] = useState("");
  const [draftPrAuthorized, setDraftPrAuthorized] = useState(false);
  const [starting, setStarting] = useState(false);
  const [error, setError] = useState("");
  const promptId = useId();
  const trimmedPrompt = prompt.trim();

  function handleOpenChange(nextOpen: boolean) {
    if (starting) return;
    setOpen(nextOpen);
    if (!nextOpen) setDraftPrAuthorized(false);
  }

  async function handleSubmit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (starting || !trimmedPrompt) return;

    setStarting(true);
    setError("");
    try {
      await launchQuickTask(projectPath, trimmedPrompt, draftPrAuthorized);
      setPrompt("");
      setDraftPrAuthorized(false);
      setOpen(false);
      onStarted(projectPath);
    } catch (err) {
      setError(describeError(err));
    } finally {
      setStarting(false);
    }
  }

  return (
    <Dialog open={open} onOpenChange={handleOpenChange}>
      <DialogTrigger asChild>
        <Button type="button" size="sm">Quick task</Button>
      </DialogTrigger>
      <DialogContent className="max-h-[90dvh] w-[calc(100%-2rem)] overflow-y-auto">
        <DialogHeader>
          <DialogTitle>Start a quick task</DialogTitle>
          <DialogDescription>
            LoopDeck runs the task in a separate Git worktree for this project.
          </DialogDescription>
        </DialogHeader>
        <form className="space-y-4" onSubmit={handleSubmit}>
          <div className="space-y-2">
            <Label htmlFor={promptId}>Task prompt or issue text</Label>
            <Textarea
              id={promptId}
              value={prompt}
              rows={5}
              required
              disabled={starting}
              onChange={(event) => setPrompt(event.target.value)}
            />
          </div>
          <label className="flex items-start gap-2 text-sm">
            <input
              type="checkbox"
              className="mt-0.5 size-4 shrink-0 accent-primary"
              checked={draftPrAuthorized}
              disabled={starting}
              onChange={(event) => setDraftPrAuthorized(event.target.checked)}
            />
            Allow LoopDeck to push the branch and open a draft PR after verification passes.
          </label>
          {error && <p className="break-words text-sm text-destructive" role="alert">{error}</p>}
          <DialogFooter>
            <Button type="submit" disabled={starting || !trimmedPrompt}>
              {starting ? "Starting…" : "Start task"}
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  );
}
