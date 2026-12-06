import { useState } from "react";
import { getRunWorktreeDiff } from "../../lib/tauri";
import type { RunWorktreeDiff, RunWorktreeReview } from "../../types";

const changeLabels: Record<string, string> = {
  M: "modified",
  A: "added",
  D: "deleted",
  R: "renamed",
  C: "copied",
  T: "type changed",
  U: "unmerged",
};

function describeChange(status: string) {
  if (status === "??") return "Untracked";
  if (["DD", "AU", "UD", "UA", "DU", "AA", "UU"].includes(status)) return "Merge conflict";
  const [index, workingTree] = status;
  return [
    changeLabels[index] && `Staged ${changeLabels[index]}`,
    changeLabels[workingTree] && `Unstaged ${changeLabels[workingTree]}`,
  ].filter(Boolean).join(" · ") || status;
}

export function RunWorktreeChanges({ projectPath, planId, review }: {
  projectPath: string;
  planId: string;
  review: RunWorktreeReview;
}) {
  const [open, setOpen] = useState(false);
  const [diff, setDiff] = useState<RunWorktreeDiff | null>(null);
  const [error, setError] = useState(false);
  const toggleDiff = async () => {
    setOpen(!open);
    if (open) return;
    setDiff(null);
    setError(false);
    try {
      setDiff(await getRunWorktreeDiff(projectPath, planId, review.path));
    } catch {
      setError(true);
    }
  };

  if (review.state === "missing") return <p>The recorded worktree is no longer linked.</p>;
  if (review.state !== "available") return <p>Couldn’t read this worktree’s changes.</p>;
  if (!review.changes.length) return <p>No uncommitted changes.</p>;

  const hasTrackedChanges = review.changes.some(change => change.status !== "??");
  return (
    <div className="space-y-2">
      <p className="font-medium">{review.changes.length} uncommitted {review.changes.length === 1 ? "file" : "files"}</p>
      <ul className="max-h-48 space-y-1 overflow-auto">
        {review.changes.map(change => (
          <li key={change.path} className="flex flex-wrap items-baseline gap-x-2 break-all">
            <code className="whitespace-pre-wrap">{change.original_path ? `${change.original_path} → ` : ""}{change.path}</code>
            <span className="text-muted-foreground">{describeChange(change.status)}</span>
          </li>
        ))}
      </ul>
      {hasTrackedChanges && (
        <button
          type="button"
          aria-expanded={open}
          onClick={() => void toggleDiff()}
          className="rounded-md border border-border px-2 py-1 font-medium hover:bg-accent"
        >
          {open ? "Hide diff" : "View tracked diff"}
        </button>
      )}
      {open && (
        <div className="space-y-2">
          {error && <p role="status">Couldn’t load the diff. Close and reopen it to try again.</p>}
          {!diff && !error && <p role="status">Loading diff…</p>}
          {diff && (
            <>
              {diff.staged && <Patch label="Staged changes" value={diff.staged} />}
              {diff.unstaged && <Patch label="Unstaged changes" value={diff.unstaged} />}
              {!diff.staged && !diff.unstaged && <p>No tracked text diff available.</p>}
              {diff.truncated && <p>Preview truncated. Open the worktree to see the full diff.</p>}
            </>
          )}
        </div>
      )}
    </div>
  );
}

function Patch({ label, value }: { label: string; value: string }) {
  return (
    <div className="space-y-1">
      <p className="font-medium">{label}</p>
      <pre className="max-h-56 overflow-auto rounded-md bg-background p-2">{value}</pre>
    </div>
  );
}
