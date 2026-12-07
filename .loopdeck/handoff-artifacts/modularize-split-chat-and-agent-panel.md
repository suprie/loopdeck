---
artifact: modularize-split-chat-and-agent-panel
author_role: planner
phase: modularize/split-chat-and-agent-panel
type: report
created: 2026-12-06
summary: Chat and AgentPanel delegate transcript rendering, pending approval cards, and streaming to focused frontend modules.
---

## Summary

The split keeps both components at their existing import paths. Chat owns the composer. AgentPanel owns the layout and history menu.

## Requirements

- R1. `ChatMessageList` renders completed turns, loop markers, optimistic user text, live content, and retry states.
- R2. `PendingInteractionCards` composes the existing question, tool approval, and plan approval cards above the composer.
- R3. `useChatMessageListScroll` controls follow mode during streaming and returns to the latest turn on send or transcript replacement.
- R4. `useAgentSession` handles conversation selection, recovery, and pending interaction responses.
- R5. `useAgentStreamingTurn` handles Tauri channel events, per-project stream state, and terminal cleanup.

## Constraints

- C1. Keep the public imports and the `ChatProps` contract available to existing callers.
- C2. Keep streamed output visible until the transcript reload completes.
- C3. Keep pending requests in the existing per-project store so the panel can restore them after navigation.

## Non-Goals

- UI redesign and new features.
- Changes to scheduling, execution semantics, IPC contracts, or SQLite schemas.
- Changes to the other modularization loops.

## Verification

- `npm run test:frontend` passed all 43 tests.
- `npm run build` passed TypeScript and Vite.
- A server-rendered comparison matched the baseline Chat markup in 14 states.
- The approval, session, and channel handler bodies match the baseline after accounting for the new hook interfaces.
