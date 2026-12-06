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

export interface LogFileInfo {
  name: string;
  size_bytes: number;
}

export interface LogInfo {
  dir: string | null;
  files: LogFileInfo[];
  total_bytes: number;
  max_files: number;
}
