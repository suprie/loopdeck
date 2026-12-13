/** Tauri can reject with a structured error, an Error instance, or a string. */
export function describeError(error: unknown): string {
  if (error == null) return "Unknown error";
  if (typeof error === "object" && "message" in error && typeof error.message === "string" && error.message) {
    return error.message;
  }
  return String(error);
}
