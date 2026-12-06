import { invoke } from "@tauri-apps/api/core";
import type { LogInfo } from "../../types/app";

/**
 * Snapshot of the log directory (path, retained files + sizes, total, cap) for
 * the Settings → Diagnostics panel. Reads names/sizes only — never contents.
 * Rust: get_log_info() -> Result<LogInfo, AppError>
 */
export async function getLogInfo(): Promise<LogInfo> {
  return invoke<LogInfo>("get_log_info");
}

/**
 * Open the log directory in the OS file manager (Finder on macOS) so the user
 * can inspect or share diagnostics.
 * Rust: reveal_log_dir() -> Result<(), AppError>
 */
export async function revealLogDir(): Promise<void> {
  return invoke<void>("reveal_log_dir");
}
