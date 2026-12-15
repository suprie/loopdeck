import { useEffect, useState } from "react";
import { getProjectGitActivity } from "../../lib/tauri";
import { relativeTime } from "../../lib/time";
import type { ProjectGitActivity, ProjectGitWorktree } from "../../types";
import { Button } from "../ui/button";
import { Section } from "./Section";

const worktreeLabels: Record<ProjectGitWorktree["kind"], string> = {
  project: "Project",
  loopdeck: "LoopDeck",
  external: "External",
};

type ActivityState =
  | { status: "loading" }
  | { status: "error" }
  | { status: "ready"; activity: ProjectGitActivity };

export function RepositoryActivity({
  projectPath,
  lastModified,
}: {
  projectPath: string;
  lastModified: string | null;
}) {
  const [state, setState] = useState<ActivityState>({ status: "loading" });
  const [refreshRequest, setRefreshRequest] = useState(0);
  const loading = state.status === "loading";

  useEffect(() => {
    let active = true;
    getProjectGitActivity(projectPath).then(
      (activity) => {
        if (active) setState({ status: "ready", activity });
      },
      () => {
        if (active) setState({ status: "error" });
      },
    );
    return () => {
      active = false;
    };
  }, [projectPath, refreshRequest]);

  function refresh() {
    if (loading) return;
    setState({ status: "loading" });
    setRefreshRequest((request) => request + 1);
  }

  return (
    <Section
      label="Repository Activity"
      actions={
        <Button
          type="button"
          variant="ghost"
          size="sm"
          aria-label="Refresh repository activity"
          aria-disabled={loading}
          className="aria-disabled:cursor-not-allowed aria-disabled:opacity-50"
          onClick={refresh}
        >
          Refresh
        </Button>
      }
    >
      <div className="space-y-4 text-xs">
        {lastModified && (
          <p>
            <span className="text-muted-foreground">Last modified · </span>
            <time dateTime={lastModified}>{relativeTime(lastModified)}</time>
          </p>
        )}
        <div role="status" className={loading ? "text-muted-foreground" : "sr-only"}>
          {loading && "Loading Git activity…"}
          {state.status === "ready" && "Git activity updated."}
        </div>
        {state.status === "error" && (
          <p role="alert">Git activity is unavailable. Select Refresh to try again.</p>
        )}
        {state.status === "ready" && (
          <ActivityLists activity={state.activity} />
        )}
      </div>
    </Section>
  );
}

function ActivityLists({ activity }: { activity: ProjectGitActivity }) {
  return (
    <>
      <div>
        <h3 className="mb-1 font-semibold">Worktrees</h3>
        {activity.worktrees.length === 0 ? (
          <p className="text-muted-foreground">No active worktrees.</p>
        ) : (
          <>
            <ul className="divide-y divide-border">
              {activity.worktrees.map(({ path, branch, kind, changes }) => (
                <li key={path} className="py-2">
                  <div className="flex flex-wrap items-baseline justify-between gap-x-4 gap-y-1">
                    <div className="flex min-w-0 flex-wrap items-baseline gap-x-2">
                      <span className="font-mono [overflow-wrap:anywhere]">
                        {branch ?? "Detached HEAD"}
                      </span>
                      <span className="text-muted-foreground">{worktreeLabels[kind]}</span>
                    </div>
                    <span className="tabular-nums">
                      {changes === null
                        ? "Changes unavailable"
                        : changes.files === 0
                          ? "Clean"
                          : `${changes.files} changed ${changes.files === 1 ? "file" : "files"} · +${changes.added} −${changes.deleted}`}
                    </span>
                  </div>
                  <p className="mt-1 font-mono text-muted-foreground [overflow-wrap:anywhere]">
                    {path}
                  </p>
                </li>
              ))}
            </ul>
            {activity.worktrees.some(({ changes }) => changes && changes.files > 0) && (
              <p className="text-muted-foreground">
                File counts include untracked files. Line counts cover tracked files.
              </p>
            )}
          </>
        )}
      </div>
      <div>
        <h3 className="mb-1 font-semibold">Recent commits</h3>
        {activity.commits.length === 0 ? (
          <p className="text-muted-foreground">No commits yet.</p>
        ) : (
          <ol className="divide-y divide-border">
            {activity.commits.map(({ hash, subject, committed_at }) => (
              <li key={hash} className="flex flex-wrap items-baseline justify-between gap-x-4 gap-y-1 py-2">
                <div className="flex min-w-0 flex-wrap items-baseline gap-x-2">
                  <code className="text-muted-foreground" title={hash}>{hash.slice(0, 12)}</code>
                  <span className="[overflow-wrap:anywhere]">{subject || "No commit message"}</span>
                </div>
                <time
                  className="shrink-0 text-muted-foreground"
                  dateTime={committed_at}
                  title={new Date(committed_at).toLocaleString()}
                >
                  {relativeTime(committed_at)}
                </time>
              </li>
            ))}
          </ol>
        )}
      </div>
    </>
  );
}
