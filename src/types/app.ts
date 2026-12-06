/** Structured error returned from Rust AppError. */
export interface AppError {
  message: string;
  kind:
    | "io"
    | "yaml"
    | "walkdir"
    | "projectNotFound"
    | "invalidPath"
    | "scan"
    | "config"
    | "lockError"
    | "projectAlreadyExists"
    | "conflict"
    | "agent"
    | "turnStopped"
    | "turnInterrupted";
}

/** One retained log file, surfaced in Settings → Diagnostics. Mirrors Rust `LogFileInfo`. */
export interface LogFileInfo {
  /** File name, e.g. `loopdeck.log.2026-07-23`. */
  name: string;
  /** Size in bytes. */
  size_bytes: number;
}

/**
 * Snapshot of the log directory for Settings → Diagnostics. Mirrors Rust
 * `LogInfo`. The backend reads only file names/sizes — never contents — so
 * this surface can't exfiltrate whatever a log line might contain.
 */
export interface LogInfo {
  /** Absolute path to the log directory; `null` when logging is stderr-only. */
  dir: string | null;
  /** Retained `loopdeck.log*` files, newest-first. */
  files: LogFileInfo[];
  /** Total bytes across `files`. */
  total_bytes: number;
  /** Configured retention cap (max daily files kept on disk). */
  max_files: number;
}
