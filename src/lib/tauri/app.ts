import { invoke } from "@tauri-apps/api/core";
import type { LogInfo } from "../../types/app";

export async function getLogInfo(): Promise<LogInfo> {
  return invoke<LogInfo>("get_log_info");
}

export async function revealLogDir(): Promise<void> {
  return invoke<void>("reveal_log_dir");
}
