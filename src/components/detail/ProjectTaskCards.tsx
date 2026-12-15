import { useState } from "react";
import { Plus } from "lucide-react";
import { boardColumns, type BoardColumn } from "../../lib/projectPlanning";
import type { ProjectTask, ProjectTaskEdit, ProjectTaskStatus } from "../../types";
import { Button } from "../ui/button";
import { Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle } from "../ui/dialog";

const taskColumns: Record<ProjectTaskStatus, BoardColumn> = {
  backlog: "backlog",
  in_progress: "active",
  done: "done",
};
const statuses = Object.entries(taskColumns).map(([status, column]) => ({
  status,
  label: boardColumns.find(item => item.id === column)!.label,
}));

type Edit = (change: ProjectTaskEdit) => Promise<boolean>;

export function ProjectTaskRow({ tasks, disabled, onSelect, edit }: {
  tasks: ProjectTask[];
  disabled: boolean;
  onSelect: (id: string) => void;
  edit: Edit;
}) {
  return (
    <tr className="border-t border-border">
      <th scope="row" className="bg-surface/50 p-3 align-top text-sm font-semibold">Tasks</th>
      {boardColumns.map(({ id }) => (
        <td key={id} data-column={id} className="border-l border-border p-2 align-top">
          <div className="flex flex-col gap-2">
            {tasks.filter(task => taskColumns[task.status] === id).map(task => (
              <div key={task.id} className="rounded-md border border-border bg-card p-2.5">
                <button id={`project-task-${task.id}`} type="button" onClick={() => onSelect(task.id)}
                  className="block w-full break-words rounded text-left text-sm font-medium hover:text-primary focus-visible:outline-2 focus-visible:outline-ring">
                  {task.title}
                </button>
                {task.checklist.length > 0 && <p className="mt-1 text-xs text-muted-foreground">
                  {task.checklist.filter(item => item.checked).length}/{task.checklist.length} checked
                </p>}
                <select aria-label={`Status for ${task.title}`} value={task.status} disabled={disabled}
                  onChange={event => void edit({ kind: "set_status", id: task.id, status: event.target.value as ProjectTaskStatus })}
                  className="mt-2 min-h-8 w-full rounded border border-border bg-card px-1.5 text-xs text-foreground focus-visible:outline-2 focus-visible:outline-ring">
                  {statuses.map(({ status, label }) => <option key={status} value={status}>{label}</option>)}
                </select>
              </div>
            ))}
          </div>
        </td>
      ))}
    </tr>
  );
}

export function ProjectTaskDialog({ task, creating, disabled, error, edit, onClose, onRestoreFocus }: {
  task?: ProjectTask;
  creating: boolean;
  disabled: boolean;
  error?: string;
  edit: Edit;
  onClose: () => void;
  onRestoreFocus: () => void;
}) {
  const [title, setTitle] = useState("");
  return (
    <Dialog open onOpenChange={open => { if (!open) onClose(); }}>
      <DialogContent className="max-h-[85vh] overflow-y-auto"
        onCloseAutoFocus={event => { event.preventDefault(); onRestoreFocus(); }}>
        <DialogHeader>
          <DialogTitle>{creating ? "Add task" : task?.title}</DialogTitle>
          <DialogDescription>{creating ? "Add a standalone task to the backlog." : "Task checklist"}</DialogDescription>
        </DialogHeader>
        {task && task.checklist.length > 0 && (
          <ul className="space-y-2">
            {task.checklist.map((item, index) => (
              <li key={index}>
                <label className="flex cursor-pointer items-start gap-2 break-words text-sm">
                  <input type="checkbox" checked={item.checked} disabled={disabled} className="mt-1 accent-primary"
                    onChange={event => void edit({ kind: "set_check", id: task.id, index, title: item.title, checked: event.target.checked })} />
                  <span className="min-w-0">{item.title}</span>
                </label>
              </li>
            ))}
          </ul>
        )}
        {error && <p role="alert" className="text-sm text-destructive">{error}</p>}
        <form className="flex items-end gap-2" onSubmit={async event => {
          event.preventDefault();
          const change = task
            ? { kind: "add_check" as const, id: task.id, title }
            : { kind: "create" as const, title };
          if (!title.trim() || !await edit(change)) return;
          setTitle("");
          if (creating) onClose();
        }}>
          <label className="grid min-w-0 flex-1 gap-1 text-sm">
            {creating ? "Task title" : "Checklist item"}
            <input value={title} onChange={event => setTitle(event.target.value)} autoFocus={creating}
              className="min-h-9 rounded-md border border-border bg-card px-2 text-sm focus-visible:outline-2 focus-visible:outline-ring" />
          </label>
          <Button type="submit" size="sm" disabled={disabled || !title.trim()}>
            <Plus size={14} aria-hidden /> {creating ? "Add task" : "Add item"}
          </Button>
        </form>
      </DialogContent>
    </Dialog>
  );
}
