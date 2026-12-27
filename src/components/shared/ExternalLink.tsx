import type { AnchorHTMLAttributes } from "react";

export function ExternalLink({ href, children, ...props }: AnchorHTMLAttributes<HTMLAnchorElement> & { href: string }) {
  const safe = /^https?:/i.test(href);
  return (
    <a {...props} href={safe ? href : undefined} onClick={event => {
      event.preventDefault();
      if (!safe) return;
      void import("@tauri-apps/plugin-shell")
        .then(shell => shell.open(href))
        .catch(() => window.open(href, "_blank", "noopener,noreferrer"));
    }}>
      {children}
    </a>
  );
}
