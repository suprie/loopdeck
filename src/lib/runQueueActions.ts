import { useStreamingState } from "../store/streamingState";
import { queueRun } from "./tauri";

export async function startQueuedRun(projectPath: string, expectedPlanId?: string): Promise<void> {
  const streaming = useStreamingState.getState();
  streaming.beginTurn(projectPath);
  try {
    await queueRun(projectPath, expectedPlanId);
  } catch (error) {
    streaming.clear(projectPath);
    throw error;
  }
}
