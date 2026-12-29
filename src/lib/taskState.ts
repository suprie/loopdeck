import type { TaskRecord } from "../types";

export function mergeTask(
  tasks: Record<string, TaskRecord>,
  task: TaskRecord,
): Record<string, TaskRecord> {
  const next = { ...tasks };
  if (task.status === "deleted") {
    delete next[task.id];
    return next;
  }
  const prev = next[task.id];
  next[task.id] = {
    id: task.id,
    subject: task.subject || prev?.subject || "",
    status: task.status === "updated" && prev ? prev.status : task.status,
  };
  return next;
}
