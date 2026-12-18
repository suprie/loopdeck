export function openFolderLabel(userAgent = ""): string {
  if (userAgent.includes("Macintosh")) return "Open in Finder";
  if (userAgent.includes("Windows NT")) return "Open in File Explorer";
  return "Open folder";
}
