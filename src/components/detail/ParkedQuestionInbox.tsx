import { AlertTriangle, Loader2, RotateCcw } from "lucide-react";
import { parkedInbox } from "../../lib/nightRun";
import type { AskUserQuestionAnswers, RunPlan } from "../../types";
import { Button } from "../ui/button";
import { AskUserQuestionCard } from "./AskUserQuestionCard";

interface ParkedQuestionInboxProps {
  plan: RunPlan;
  idToTitle: Record<string, string>;
  retryingId: string | null;
  answeringId: string | null;
  busy: boolean;
  running: boolean;
  onRetry: (executionId: string) => void;
  onAnswer: (executionId: string, answers: AskUserQuestionAnswers) => void;
}

export function ParkedQuestionInbox({
  plan,
  idToTitle,
  retryingId,
  answeringId,
  busy,
  running,
  onRetry,
  onAnswer,
}: ParkedQuestionInboxProps) {
  const cards = parkedInbox(plan);
  if (cards.length === 0) return null;

  return (
    <section className="mt-4 border-t border-border pt-3">
      <h3 className="mb-2 text-xs font-semibold">Parked questions ({cards.length})</h3>
      <ul className="space-y-2">
        {cards.map(({ phase, questions }) => {
          const id = phase.execution_id;
          return (
            <li key={id} className="rounded bg-amber-500/5 px-2.5 py-2">
              <div className="mb-1 flex items-start gap-1.5 break-words text-xs font-medium">
                <AlertTriangle size={12} className="mt-0.5 shrink-0 text-[var(--warning)]" aria-hidden="true" />
                <span className="min-w-0">{idToTitle[id] ?? id}</span>
              </div>
              {questions ? (
                <AskUserQuestionCard
                  questions={questions}
                  disabled={busy}
                  submitLabel={answeringId === id ? "Saving answers…" : "Answer & requeue"}
                  onSubmit={(answers) => onAnswer(id, answers)}
                />
              ) : phase.park_payload && (
                <p className="break-words text-xs leading-relaxed text-muted-foreground">
                  {phase.park_payload}
                </p>
              )}
              {!running && (
                <Button type="button" size="sm" variant="ghost" disabled={busy} onClick={() => onRetry(id)}>
                  {retryingId === id ? <Loader2 className="animate-spin" /> : <RotateCcw />}
                  {questions ? "Retry without answers" : "Retry phase"}
                </Button>
              )}
            </li>
          );
        })}
      </ul>
    </section>
  );
}
