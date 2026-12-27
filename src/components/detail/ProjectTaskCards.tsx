import { useEffect, useState, type FormEvent } from "react";
import { Plus, Trash2 } from "lucide-react";
import { deleteLocalTask, editLocalTask, saveLocalTask, startLocalTask } from "../../lib/tauri";
import { boardColumns, taskColumn, taskPlacementFor, type BoardColumn } from "../../lib/projectPlanning";
import type { LocalTaskEdit, LocalTaskView } from "../../types";
import { Button } from "../ui/button";
import { Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle } from "../ui/dialog";
import { statusLabels, TaskAttempt } from "./TaskAttempt";

type Mutate = (action: () => Promise<unknown>) => Promise<boolean>;

const fieldClass = "w-full rounded-md border border-border bg-card px-2 py-1.5 text-sm focus-visible:outline-2 focus-visible:outline-ring";

export function taskTitle({ task }: LocalTaskView) {
  return task.prompt.split("\n", 1)[0];
}

function moveTargets(view: LocalTaskView) {
  return boardColumns.filter(({ id }) => id === taskColumn(view) || taskPlacementFor(view, id));
}

function cardDetail({ task, question }: LocalTaskView) {
  const attempt = task.attempts[task.attempts.length - 1];
  const checks = task.checklist.length > 0
    ? `${task.checklist.filter(item => item.checked).length}/${task.checklist.length} checked` : "";
  return [question ? "Needs your answer" : attempt && statusLabels[attempt.status], checks].filter(Boolean).join(" · ");
}

export function ProjectTaskRow({ tasks, disabled, onSelect, onMove }: {
  tasks: LocalTaskView[];
  disabled: boolean;
  onSelect: (id: string) => void;
  onMove: (view: LocalTaskView, column: BoardColumn) => void;
}) {
  const [draggedId, setDraggedId] = useState<string>();
  const [hovered, setHovered] = useState<BoardColumn>();
  const dragged = tasks.find(({ task }) => task.id === draggedId);
  const clearDrag = () => {
    setDraggedId(undefined);
    setHovered(undefined);
  };
  return (
    <tr className="border-t border-border">
      <th scope="row" className="bg-surface/50 p-3 align-top text-sm font-semibold">Tasks</th>
      {boardColumns.map(({ id }) => {
        const acceptsDrop = Boolean(dragged && !disabled && taskPlacementFor(dragged, id));
        return (
          <td key={id} data-column={id}
            className={`border-l border-border p-2 align-top ${acceptsDrop ? hovered === id ? "bg-accent ring-1 ring-inset ring-primary" : "bg-accent/40" : ""}`}
            onDragOver={event => {
              setHovered(acceptsDrop ? id : undefined);
              if (!acceptsDrop) return;
              event.preventDefault();
              event.dataTransfer.dropEffect = "move";
            }}
            onDrop={event => {
              if (!acceptsDrop || !dragged) return;
              event.preventDefault();
              clearDrag();
              onMove(dragged, id);
            }}>
            <div className="flex flex-col gap-2">
              {tasks.filter(view => taskColumn(view) === id).map(view => {
                const targets = moveTargets(view);
                const title = taskTitle(view);
                const detail = cardDetail(view);
                return (
                  <div key={view.task.id} data-dragging={draggedId === view.task.id}
                    draggable={!disabled && targets.length > 1}
                    onDragStart={event => {
                      event.dataTransfer.effectAllowed = "move";
                      event.dataTransfer.setData("text/plain", title);
                      setDraggedId(view.task.id);
                    }}
                    onDragEnd={clearDrag}
                    className="rounded-md border border-border bg-card p-2.5 data-[dragging=true]:opacity-50">
                    <button id={`project-task-${view.task.id}`} type="button" onClick={() => onSelect(view.task.id)}
                      className="block w-full rounded text-left text-sm font-medium hover:text-primary focus-visible:outline-2 focus-visible:outline-ring">
                      <span className="line-clamp-3 break-words">{title}</span>
                    </button>
                    {detail && <p className="mt-1 text-xs text-muted-foreground">{detail}</p>}
                    {targets.length > 1 && (
                      <select aria-label={`Status for ${title}`} value={id} disabled={disabled}
                        onChange={event => onMove(view, event.target.value as BoardColumn)}
                        className="mt-2 min-h-8 w-full rounded border border-border bg-card px-1.5 text-xs text-foreground focus-visible:outline-2 focus-visible:outline-ring">
                        {targets.map(target => <option key={target.id} value={target.id}>{target.label}</option>)}
                      </select>
                    )}
                  </div>
                );
              })}
            </div>
          </td>
        );
      })}
    </tr>
  );
}

function readDraft(key: string): { prompt: string; check: string } {
  try {
    const draft = JSON.parse(localStorage.getItem(key) ?? "{}");
    return {
      prompt: typeof draft.prompt === "string" ? draft.prompt : "",
      check: typeof draft.check === "string" ? draft.check : "",
    };
  } catch {
    return { prompt: "", check: "" };
  }
}

export function NewTaskDialog({ projectPath, disabled, error, mutate, onSaved, onClose, onRestoreFocus }: {
  projectPath: string;
  disabled: boolean;
  error?: string;
  mutate: Mutate;
  onSaved: (id: string) => void;
  onClose: () => void;
  onRestoreFocus: () => void;
}) {
  const draftKey = `loopdeck:task-draft:${projectPath}`;
  const [draft, setDraft] = useState(() => readDraft(draftKey));
  const [checkOpen] = useState(draft.check !== "");
  const update = (change: Partial<typeof draft>) => {
    const next = { ...draft, ...change };
    setDraft(next);
    try { localStorage.setItem(draftKey, JSON.stringify(next)); } catch {}
  };
  const submit = async (start: boolean) => {
    if (!draft.prompt.trim()) return;
    let saved: string | undefined;
    const done = await mutate(async () => {
      saved = await saveLocalTask(projectPath, draft.prompt, draft.check.trim() || undefined);
      try { localStorage.removeItem(draftKey); } catch {}
      if (start) await startLocalTask(projectPath, saved);
    });
    if (done) onClose();
    else if (saved) onSaved(saved);
  };
  return (
    <Dialog open onOpenChange={open => { if (!open) onClose(); }}>
      <DialogContent className="max-h-[85vh] overflow-y-auto"
        onCloseAutoFocus={event => { event.preventDefault(); onRestoreFocus(); }}>
        <DialogHeader>
          <DialogTitle>New task</DialogTitle>
          <DialogDescription>Write down an idea or a bug. Save it for later, or have Codex start on it now.</DialogDescription>
        </DialogHeader>
        <form className="space-y-3" onSubmit={event => { event.preventDefault(); void submit(false); }}>
          <label className="grid gap-1 text-sm">
            What needs doing?
            <textarea value={draft.prompt} onChange={event => update({ prompt: event.target.value })}
              autoFocus rows={4} maxLength={16000} className={`${fieldClass} resize-y`} />
          </label>
          <details className="text-sm" open={checkOpen}>
            <summary className="w-fit cursor-pointer text-xs text-muted-foreground">Add a check command</summary>
            <label className="mt-2 grid gap-1 text-xs">
              Command to run after Codex finishes
              <input value={draft.check} onChange={event => update({ check: event.target.value })}
                maxLength={4096} placeholder="npm test" className={`${fieldClass} font-mono`} />
            </label>
          </details>
          {error && <p role="alert" className="break-words text-sm text-destructive">{error}</p>}
          <div className="flex flex-wrap justify-end gap-2">
            <Button type="submit" variant="outline" size="sm" disabled={disabled || !draft.prompt.trim()}>Save for later</Button>
            <Button type="button" size="sm" disabled={disabled || !draft.prompt.trim()} onClick={() => void submit(true)}>Start now</Button>
          </div>
        </form>
      </DialogContent>
    </Dialog>
  );
}

export function ProjectTaskDialog({ projectPath, view, disabled, error, mutate, refresh, onClose, onRestoreFocus }: {
  projectPath: string;
  view: LocalTaskView;
  disabled: boolean;
  error?: string;
  mutate: Mutate;
  refresh: () => Promise<void>;
  onClose: () => void;
  onRestoreFocus: () => void;
}) {
  const { task } = view;
  const started = task.attempts.length > 0;
  const [prompt, setPrompt] = useState(task.prompt);
  const [check, setCheck] = useState("");
  const [confirmDelete, setConfirmDelete] = useState(false);
  const edited = !started && prompt.trim() !== task.prompt;
  const edit = (change: LocalTaskEdit) => mutate(() => editLocalTask(projectPath, task.id, change));

  useEffect(() => {
    if (started) setPrompt(task.prompt);
  }, [started, task.prompt]);

  const addCheck = async (event: FormEvent) => {
    event.preventDefault();
    if (check.trim() && await edit({ kind: "add_check", title: check })) setCheck("");
  };
  const close = async () => {
    if (!edited || !prompt.trim() || await edit({ kind: "set_prompt", prompt })) onClose();
  };
  const start = () => mutate(async () => {
    if (edited) await editLocalTask(projectPath, task.id, { kind: "set_prompt", prompt });
    await startLocalTask(projectPath, task.id);
  });

  return (
    <Dialog open onOpenChange={open => { if (!open) void close(); }}>
      <DialogContent className="max-h-[85vh] overflow-y-auto"
        onCloseAutoFocus={event => { event.preventDefault(); onRestoreFocus(); }}>
        <DialogHeader>
          <DialogTitle className="break-words pr-6">{taskTitle(view)}</DialogTitle>
          <DialogDescription>{boardColumns.find(({ id }) => id === taskColumn(view))?.label}</DialogDescription>
        </DialogHeader>
        {started ? (
          task.prompt.includes("\n") && <p className="whitespace-pre-wrap break-words text-sm">{task.prompt}</p>
        ) : (
          <label className="grid gap-1 text-sm">
            Task
            <textarea value={prompt} onChange={event => setPrompt(event.target.value)} rows={4} maxLength={16000}
              className={`${fieldClass} resize-y`} />
          </label>
        )}
        {task.checklist.length > 0 && (
          <ul className="space-y-2">
            {task.checklist.map((item, index) => (
              <li key={index}>
                <label className="flex cursor-pointer items-start gap-2 break-words text-sm">
                  <input type="checkbox" checked={item.checked} disabled={disabled} className="mt-1 accent-primary"
                    onChange={event => void edit({ kind: "set_check", index, title: item.title, checked: event.target.checked })} />
                  <span className="min-w-0">{item.title}</span>
                </label>
              </li>
            ))}
          </ul>
        )}
        <form className="flex items-end gap-2" onSubmit={event => void addCheck(event)}>
          <label className="grid min-w-0 flex-1 gap-1 text-sm">
            Checklist item
            <input value={check} onChange={event => setCheck(event.target.value)} maxLength={500} className={fieldClass} />
          </label>
          <Button type="submit" variant="outline" size="sm" disabled={disabled || !check.trim()}>
            <Plus size={14} aria-hidden /> Add item
          </Button>
        </form>
        {error && <p role="alert" className="break-words text-sm text-destructive">{error}</p>}
        {started ? <TaskAttempt path={projectPath} view={view} refresh={refresh} /> : (
          <div className="flex flex-wrap items-center gap-2 border-t border-border pt-3">
            <Button type="button" size="sm" disabled={disabled || !prompt.trim()} onClick={() => void start()}>Start with Codex</Button>
            {edited && (
              <Button type="button" variant="outline" size="sm" disabled={disabled || !prompt.trim()}
                onClick={() => void edit({ kind: "set_prompt", prompt })}>Save changes</Button>
            )}
            <Button type="button" variant="ghost" size="sm" className="ml-auto" disabled={disabled}
              onClick={async () => {
                if (!confirmDelete) setConfirmDelete(true);
                else if (await mutate(() => deleteLocalTask(projectPath, task.id))) onClose();
              }}>
              <Trash2 size={14} aria-hidden /> {confirmDelete ? "Confirm delete" : "Delete"}
            </Button>
          </div>
        )}
      </DialogContent>
    </Dialog>
  );
}
