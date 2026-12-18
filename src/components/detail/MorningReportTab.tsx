import { useEffect, useState, type ReactNode } from "react";
import { AlertTriangle, CheckCircle2, ExternalLink, Skull, XCircle } from "lucide-react";
import * as api from "../../lib/tauri";
import { formatDuration, VERDICT_COLOR, VERDICT_LABEL } from "../../lib/nightRun";
import { morningReportReady } from "../../lib/rail";
import { useAppStore } from "../../store/appStore";
import { Button } from "../ui/button";
import { AdjudicationRecords } from "./AdjudicationRecords";
import type { RunPlan, RunReport } from "../../types";

interface MorningReportTabProps {
  projectPath: string;
  plan: RunPlan;
  ready: boolean;
  active: boolean;
  idToTitle: Record<string, string>;
  parkedQuestions: ReactNode;
  onOpenLive: () => void;
  onRefresh: () => void;
}

export function MorningReportTab({
  projectPath,
  plan,
  ready,
  active,
  idToTitle,
  parkedQuestions,
  onOpenLive,
  onRefresh,
}: MorningReportTabProps) {
  const [report, setReport] = useState<RunReport | null>(null);
  const [refreshError, setRefreshError] = useState(false);
  const seenPlanId = useAppStore((s) => s.morningReportSeen[projectPath]);
  const markMorningReportSeen = useAppStore((s) => s.markMorningReportSeen);
  const hasReport = report?.plan.id === plan.id;

  useEffect(() => {
    if (!ready && !hasReport) return;
    let disposed = false;
    api.getRunReport(projectPath)
      .then((result) => {
        if (disposed || result.plan.id !== plan.id) return;
        setReport(result);
        setRefreshError(false);
      })
      .catch(() => {
        if (!disposed) setRefreshError(true);
      });
    return () => { disposed = true; };
  }, [projectPath, plan, ready, hasReport]);

  const completedReport = ready && hasReport && morningReportReady({ plan: report.plan, active });
  useEffect(() => {
    if (completedReport && seenPlanId !== plan.id) {
      markMorningReportSeen(projectPath, plan.id);
    }
  }, [completedReport, seenPlanId, markMorningReportSeen, projectPath, plan.id]);

  if (!hasReport) {
    return (
      <div className="flex flex-wrap items-center gap-2 text-sm text-muted-foreground">
        {refreshError ? (
          <>
            <p role="alert">Could not load the morning report.</p>
            <Button type="button" size="sm" variant="outline" onClick={onRefresh}>Retry</Button>
          </>
        ) : ready ? (
          <p role="status">Loading morning report…</p>
        ) : (
          <>
            <p>The morning report is available after the run ends.</p>
            <Button type="button" size="sm" variant="outline" onClick={onOpenLive}>Open run queue</Button>
          </>
        )}
      </div>
    );
  }

  const parked = report.phases.filter((p) => p.status === "parked" && p.verdict === "parked");
  const killed = report.phases.filter((p) => p.verdict === "killed");
  const passed = report.phases.filter((p) => p.verdict === "pass");

  return (
    <section className="min-w-0">
      {refreshError && <p role="alert" className="mb-3 text-xs">Could not refresh the morning report.</p>}
      {!ready && (
        <div className="mb-3 flex flex-wrap items-center gap-2 text-xs text-muted-foreground">
          <p>{active ? "The run has resumed." : "The run has phases left to complete."}</p>
          <Button type="button" size="sm" variant="outline" onClick={onOpenLive}>Open run queue</Button>
        </div>
      )}
      <div className="mb-4 flex flex-wrap items-center gap-2">
        <h2 className="text-sm font-semibold tracking-tight">Morning report</h2>
        <span className="text-[10px] text-muted-foreground">
          {report.plan.phases.length} phase{report.plan.phases.length !== 1 ? "s" : ""} ·{" "}
          {report.plan.stall_policy === "halt" ? "halt on stall" : "continue independent"}
        </span>
        <span className="flex flex-wrap items-center gap-3 text-xs text-muted-foreground">
          <span className="flex items-center gap-1">
            <CheckCircle2 size={11} className="text-[var(--success)]" />
            {passed.length} passed
          </span>
          <span className="flex items-center gap-1">
            <AlertTriangle size={11} className="text-[var(--warning)]" />
            {parked.length} parked
          </span>
          <span className="flex items-center gap-1">
            <XCircle size={11} className="text-[var(--destructive)]" />
            {killed.length} killed
          </span>
        </span>
      </div>

      <div className="rounded-xl border border-border bg-card p-4 shadow-[var(--shadow-sm)]">
        <div className="overflow-x-auto" role="region" aria-label="Phase verdicts" tabIndex={0}>
          <table className="w-full text-xs">
            <thead>
              <tr className="border-b border-border text-[10px] uppercase tracking-wider text-muted-foreground">
                <th className="px-1.5 py-1 text-left font-medium">Phase</th>
                <th className="px-1.5 py-1 text-left font-medium">Agent</th>
                <th className="px-1.5 py-1 text-left font-medium">Verdict</th>
                <th className="px-1.5 py-1 text-right font-medium">Tokens</th>
                <th className="px-1.5 py-1 text-right font-medium">Wall Time</th>
                <th className="px-1.5 py-1 text-left font-medium">Details</th>
              </tr>
            </thead>
            <tbody>
              {report.phases.map((phase) => (
                <tr key={phase.execution_id} className="border-b border-border/50">
                  <td
                    className="max-w-48 truncate px-1.5 py-1.5 text-foreground"
                    title={phase.execution_id}
                  >
                    {idToTitle[phase.execution_id] ?? phase.execution_id}
                  </td>
                  <td className="max-w-32 break-words px-1.5 py-1.5 text-muted-foreground" title={phase.assigned_agent}>
                    {phase.assigned_agent_name ?? phase.assigned_agent ?? "Default"}
                  </td>
                  <td className="px-1.5 py-1.5">
                    <span
                      className="rounded px-1.5 py-0.5 text-[10px] font-semibold"
                      style={{ color: VERDICT_COLOR[phase.verdict] }}
                    >
                      {VERDICT_LABEL[phase.verdict]}
                    </span>
                  </td>
                  <td className="px-1.5 py-1.5 text-right tabular-nums text-muted-foreground">
                    {phase.token_usage > 0 ? phase.token_usage.toLocaleString() : "—"}
                  </td>
                  <td className="px-1.5 py-1.5 text-right tabular-nums text-muted-foreground">
                    {phase.wall_clock_secs > 0
                      ? formatDuration(phase.wall_clock_secs)
                      : "—"}
                  </td>
                  <td className="max-w-64 px-1.5 py-1.5 text-muted-foreground">
                    {phase.draft_pr_url ? (
                      <a
                        href={phase.draft_pr_url}
                        target="_blank"
                        rel="noopener noreferrer"
                        className="inline-flex items-center gap-1 text-[var(--primary)] hover:underline"
                      >
                        <ExternalLink size={10} />
                        Draft PR
                      </a>
                    ) : phase.artifact_path ? (
                      <code className="block break-all text-[10px]">{phase.artifact_path}</code>
                    ) : phase.status === "parked" && phase.reason ? (
                      <span>See parked questions</span>
                    ) : phase.reason ? (
                      <span className="break-words">{phase.reason}</span>
                    ) : (
                      "—"
                    )}
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      </div>

      <AdjudicationRecords records={report.adjudications} idToTitle={idToTitle} />

      {/* Kill callout rows: budget/stall kills pulled out of the table so the
          destructive outcomes can't hide in a row-scroll. */}
      {killed.length > 0 && (
        <div className="mt-4 rounded-xl border border-[color-mix(in_srgb,var(--destructive)_35%,transparent)] bg-card p-4">
          <div className="mb-2 text-[10px] font-semibold uppercase tracking-wider text-[var(--destructive)]">
            Killed by the run ({killed.length})
          </div>
          <ul className="space-y-1.5">
            {killed.map((phase) => (
              <li
                key={phase.execution_id}
                className="flex items-start gap-1.5 rounded bg-red-500/5 px-2.5 py-1.5 text-[11px]"
              >
                <Skull size={11} className="mt-0.5 shrink-0 text-[var(--destructive)]" />
                <span className="font-medium text-foreground">
                  {idToTitle[phase.execution_id] ?? phase.execution_id}
                </span>
                {phase.reason && (
                  <span className="min-w-0 flex-1 break-words text-muted-foreground">
                    {phase.reason}
                  </span>
                )}
              </li>
            ))}
          </ul>
        </div>
      )}

      {parkedQuestions}

      <details className="mt-4 rounded-xl border border-border bg-card p-4 text-xs">
        <summary className="cursor-pointer select-none text-[10px] font-semibold uppercase tracking-wider text-muted-foreground">
          Audit tail · {report.audit.auto_allow_count} auto-allowed ·{" "}
          {report.audit.floor_denials.length} floor denial
          {report.audit.floor_denials.length !== 1 ? "s" : ""}
        </summary>
        <div className="mt-3 space-y-2">
          {report.audit.floor_denials.length > 0 ? (
            <ul className="space-y-1">
              {report.audit.floor_denials.map((denial, i) => (
                <li
                  key={i}
                  className="rounded bg-red-500/5 px-2 py-1 font-mono text-[10px] text-muted-foreground"
                >
                  {denial}
                </li>
              ))}
            </ul>
          ) : (
            <p className="text-[11px] text-muted-foreground">No floor denials.</p>
          )}
        </div>
      </details>
    </section>
  );
}
