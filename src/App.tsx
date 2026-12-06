import { useEffect } from "react";
import { RouterProvider, router } from "./router";
import { useStuckSessions } from "./hooks/useStuckSessions";
import { useRunQueueEvents } from "./hooks/useRunQueueEvents";
import { ThemeProvider } from "./lib/theme";
import { Toaster } from "./components/ui/sonner";
import "./styles.css";

export default function App() {
  const { reconcileStuckSessions } = useStuckSessions();
  useRunQueueEvents();

  useEffect(() => {
    reconcileStuckSessions();
    const onFocus = () => reconcileStuckSessions();
    const onVisibility = () => {
      if (document.visibilityState === "visible") reconcileStuckSessions();
    };
    const refreshTimer = window.setInterval(onVisibility, 2_000);
    window.addEventListener("focus", onFocus);
    document.addEventListener("visibilitychange", onVisibility);
    return () => {
      window.clearInterval(refreshTimer);
      window.removeEventListener("focus", onFocus);
      document.removeEventListener("visibilitychange", onVisibility);
    };
  }, [reconcileStuckSessions]);

  return (
    <ThemeProvider>
      <RouterProvider router={router} />
      <Toaster />
    </ThemeProvider>
  );
}
