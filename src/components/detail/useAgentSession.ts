import { useCallback, useEffect, useRef, useState } from "react";
import type {
  ApprovalDecision,
  AskUserQuestionAnswers,
  Attachment,
  ConversationSummary,
  ConversationTurn,
  PlanApprovalDecision,
} from "../../types";
import * as api from "../../lib/tauri";
import { useAppStore } from "../../store/appStore";
import { usePendingInteractions } from "../../store/pendingInteractions";
import { useStreamingState } from "../../store/streamingState";
import { buildAllowRule } from "./chatUtils";
import { describeError, useAgentStreamingTurn } from "./useAgentStreamingTurn";

export function useAgentSession(projectPath: string) {
  const [turns, setTurns] = useState<ConversationTurn[]>([]);
  const [loading, setLoading] = useState(true);

  const [conversations, setConversations] = useState<ConversationSummary[]>([]);
  const [selectedId, setSelectedId] = useState<string>("active");

  const {
    busy,
    busyRef,
    error,
    pendingUserText,
    retrying,
    streamingBlocks,
    streamingResult,
    runStreamingTurn,
    setBusy,
    setError,
  } = useAgentStreamingTurn(projectPath);

  const [focusNonce, setFocusNonce] = useState(0);

  const pendingQuestion = usePendingInteractions((s) => s.questions[projectPath] ?? null);
  const pendingPermission = usePendingInteractions((s) => s.permissions[projectPath] ?? null);
  const pendingPlan = usePendingInteractions((s) => s.plans[projectPath] ?? null);
  const setPendingQuestion = usePendingInteractions((s) => s.setQuestion);
  const clearPendingQuestion = usePendingInteractions((s) => s.clearQuestion);
  const setPendingPermission = usePendingInteractions((s) => s.setPermission);
  const clearPendingPermission = usePendingInteractions((s) => s.clearPermission);
  const setPendingPlan = usePendingInteractions((s) => s.setPlan);
  const clearPendingPlan = usePendingInteractions((s) => s.clearPlan);

  const [planMode, setPlanMode] = useState(false);

  const [harness, setHarness] = useState<"claude" | "codex" | null>(null);
  useEffect(() => {
    let cancelled = false;
    api
      .getAgentConfig()
      .then((cfg) => {
        if (!cancelled) setHarness(cfg?.harness ?? "claude");
      })
      .catch(() => {
        if (!cancelled) setHarness(null);
      });
    return () => {
      cancelled = true;
    };
  }, []);
  const planModeUsable = harness === "claude";

  const pendingAgentStart = useAppStore((s) => s.pendingAgentStart);
  const setPendingAgentStart = useAppStore((s) => s.setPendingAgentStart);

  const mountedRef = useRef(true);
  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  const selectedIdRef = useRef(selectedId);
  useEffect(() => {
    selectedIdRef.current = selectedId;
  }, [selectedId]);

  const isActiveView = selectedId === "active";

  const loadConversation = useCallback(
    async (id: string) => {
      try {
        const data = await api.agentGetConversationById(projectPath, id);
        if (mountedRef.current) {
          setTurns(data);
          setError(null);
        }
      } catch (err) {
        if (mountedRef.current) {
          setError(describeError(err));
        }
      }
    },
    [projectPath],
  );

  const refreshConversations = useCallback(async () => {
    try {
      const list = await api.agentListConversations(projectPath);
      if (mountedRef.current) setConversations(list);
    } catch {
    }
  }, [projectPath]);

  const reload = useCallback(async () => {
    await Promise.all([loadConversation("active"), refreshConversations()]);
  }, [loadConversation, refreshConversations]);

  useEffect(() => {
    let cancelled = false;
    let pollTimer: ReturnType<typeof setTimeout> | null = null;
    async function load() {
      setLoading(true);
      setSelectedId("active");
      const pending = usePendingInteractions.getState();
      const hasPendingParking =
        !!pending.permissions[projectPath] ||
        !!pending.questions[projectPath] ||
        !!pending.plans[projectPath];
      if (hasPendingParking) {
        setBusy(true);
        busyRef.current = true;
      }
      try {
        const [turnData, convList] = await Promise.all([
          api.agentGetConversationById(projectPath, "active"),
          api.agentListConversations(projectPath),
        ]);
        if (!cancelled) {
          setTurns(turnData);
          setConversations(convList);
          setError(null);
        }
      } catch (err) {
        if (!cancelled) {
          setError(describeError(err));
        }
      } finally {
        if (!cancelled) setLoading(false);
      }

      if (!cancelled) {
        try {
          const pendingStore = usePendingInteractions.getState();
          const [perm, q, plan] = await Promise.all([
            api.agentPendingPermission(projectPath),
            api.agentPendingQuestion(projectPath),
            api.agentPendingPlan(projectPath),
          ]);
          if (perm && !pendingStore.permissions[projectPath]) {
            setPendingPermission(projectPath, {
              requestId: perm.requestId,
              toolName: perm.toolName,
              input: perm.input,
            });
          } else if (
            !perm && pendingStore.permissions[projectPath] && !pendingStore.permissions[projectPath].controlPath
          ) {
            clearPendingPermission(projectPath);
          }
          if (q && !pendingStore.questions[projectPath]) {
            setPendingQuestion(projectPath, {
              requestId: q.requestId,
              questions: q.questions,
            });
          } else if (
            !q && pendingStore.questions[projectPath] && !pendingStore.questions[projectPath].controlPath
          ) {
            clearPendingQuestion(projectPath);
          }
          const storedPlan = pendingStore.plans[projectPath];
          if (plan && (!storedPlan || storedPlan.requestId !== plan.requestId)) {
            setPendingPlan(projectPath, {
              requestId: plan.requestId,
              plan: plan.plan,
            });
          } else if (!plan && storedPlan) {
            clearPendingPlan(projectPath);
          }
        } catch {
        }
      }

      if (cancelled) return;
      let busy = false;
      try {
        busy = await api.agentIsBusy(projectPath);
      } catch {
      }
      if (!busy || cancelled) return;

      let lastTurnCount = 0;
      try {
        lastTurnCount = (
          await api.agentGetConversationById(projectPath, "active")
        ).length;
      } catch {
      }

      if (!mountedRef.current || cancelled) return;
      setBusy(true);
      busyRef.current = true;

      const poll = async () => {
        if (cancelled || !mountedRef.current) return;
        try {
          const [stillBusy, freshTurns] = await Promise.all([
            api.agentIsBusy(projectPath).catch(() => false),
            api.agentGetConversationById(projectPath, "active").catch(() => null),
          ]);
          if (cancelled || !mountedRef.current) return;

          const landed = freshTurns !== null && freshTurns.length > lastTurnCount;
          if (landed || !stillBusy) {
            if (freshTurns) setTurns(freshTurns);
            try {
              const convList = await api.agentListConversations(projectPath);
              if (!cancelled && mountedRef.current) setConversations(convList);
            } catch {
            }
            setBusy(false);
            busyRef.current = false;
            return;
          }
          if (freshTurns) setTurns(freshTurns);
          lastTurnCount = freshTurns?.length ?? lastTurnCount;
          pollTimer = setTimeout(poll, 1500);
        } catch {
          pollTimer = setTimeout(poll, 2000);
        }
      };
      pollTimer = setTimeout(poll, 1500);
    }
    load();
    return () => {
      cancelled = true;
      if (pollTimer) clearTimeout(pollTimer);
    };
  }, [projectPath]);

  useEffect(() => {
    if (pendingAgentStart && pendingAgentStart === projectPath) {
      setPendingAgentStart(null);
      void runStartLoop();
    }
  }, [pendingAgentStart, projectPath]);

  async function runStartLoop() {
    setSelectedId("active");
    const data = await api.agentGetConversationById(projectPath, "active");
    if (mountedRef.current) setTurns(data);
    await runStreamingTurn(reload);
  }

  async function runSendMessage(prompt: string, attachments: Attachment[] = []) {
    if (!prompt.trim() && attachments.length === 0) return;
    if (busyRef.current) return;
    const text = prompt.trim();

    if (selectedIdRef.current !== "active") {
      const viewedId = selectedIdRef.current;
      try {
        await api.agentPromoteToActive(projectPath, viewedId);
        setSelectedId("active");
        const data = await api.agentGetConversationById(projectPath, "active");
        if (mountedRef.current) setTurns(data);
        await refreshConversations();
      } catch (err) {
        if (mountedRef.current) setError(describeError(err));
        return;
      }
    }

    useStreamingState.getState().patch(projectPath, { pendingUserText: text });

    const usePlanMode = planMode && planModeUsable;
    setPlanMode(false);

    await runStreamingTurn(reload, text, usePlanMode, attachments);
  }

  async function handleAnswerQuestion(answers: AskUserQuestionAnswers) {
    if (!pendingQuestion) return;
    const requestId = pendingQuestion.requestId;
    try {
      await api.agentAnswerQuestion(pendingQuestion.controlPath ?? projectPath, requestId, answers);
    } catch (err) {
      if (mountedRef.current) setError(describeError(err));
      return;
    }
    const current = usePendingInteractions.getState().questions[projectPath];
    if (current?.requestId === requestId && current.controlPath === pendingQuestion.controlPath) {
      clearPendingQuestion(projectPath);
    }
  }

  async function handleAnswerPermission(decision: ApprovalDecision) {
    if (!pendingPermission) return;
    const requestId = pendingPermission.requestId;
    try {
      await api.agentAnswerPermission(pendingPermission.controlPath ?? projectPath, requestId, decision);
    } catch (err) {
      if (mountedRef.current) {
        setError(describeError(err));
      }
    }
  }

  async function handleAnswerPlan(decision: PlanApprovalDecision) {
    if (!pendingPlan) return;
    const requestId = pendingPlan.requestId;
    try {
      await api.agentAnswerPlan(pendingPlan.controlPath ?? projectPath, requestId, decision);
    } catch (err) {
      if (mountedRef.current) {
        setError(describeError(err));
      }
    }
  }

  async function handleAlwaysAllow(toolName: string, input: string) {
    if (!pendingPermission) return;
    const requestId = pendingPermission.requestId;
    const rule = buildAllowRule(toolName, input);

    try {
      await api.agentAnswerPermission(pendingPermission.controlPath ?? projectPath, requestId, { allow: true });
    } catch (err) {
      if (mountedRef.current) {
        setError(describeError(err));
        clearPendingPermission(projectPath);
      }
      return;
    }

    try {
      await api.agentAddAllowRule(projectPath, rule);
    } catch (err) {
      if (mountedRef.current) {
        setError(
          `Allowed this call, but couldn't save the "always allow" rule: ${describeError(err)}`,
        );
      }
    }
  }

  async function runReset() {
    setBusy(true);
    setError(null);
    try {
      await api.agentResetSession(projectPath);
      setSelectedId("active");
      await reload();
      if (mountedRef.current) setFocusNonce((n) => n + 1);
    } catch (err) {
      setError(describeError(err));
    } finally {
      if (mountedRef.current) setBusy(false);
    }
  }

  async function runInterrupt() {
    if (!busy) return;
    try {
      await api.agentInterrupt(projectPath);
    } catch (err) {
      setError(describeError(err));
    }
  }

  async function selectConversation(id: string) {
    setSelectedId(id);
    await loadConversation(id);
  }

  return {
    busy,
    conversations,
    error,
    focusNonce,
    isActiveView,
    loading,
    pendingPermission,
    pendingPlan,
    pendingQuestion,
    pendingUserText,
    planMode,
    planModeUsable,
    retrying,
    selectedId,
    streamingBlocks,
    streamingResult,
    turns,
    handleAlwaysAllow,
    handleAnswerPermission,
    handleAnswerPlan,
    handleAnswerQuestion,
    runInterrupt,
    runReset,
    runSendMessage,
    runStartLoop,
    selectConversation,
    setError,
    setPlanMode,
  };
}
