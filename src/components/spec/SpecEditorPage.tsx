import { useNavigate } from "@tanstack/react-router";
import { ArrowLeft } from "lucide-react";
import { useAppStore } from "../../store/appStore";
import { SpecEditor } from "../detail/SpecEditor";

interface SpecEditorPageProps {
  /** Relative to docs/epics/ — e.g. "<slug>/prd-x.md" or "<slug>/README.md". */
  relPath: string;
  workspacePath?: string;
}

export function SpecEditorPage({ relPath, workspacePath }: SpecEditorPageProps) {
  const navigate = useNavigate();
  const selectedProject = useAppStore((s) =>
    s.projects.find((p) => p.path === (workspacePath ?? s.selectedProjectPath))
  );
  const projectPath = selectedProject?.path;

  const filename = relPath.split("/").pop() || relPath;

  const handleCancel = () => {
    if (workspacePath) void navigate({ to: "/project/$projectPath", params: { projectPath: workspacePath } });
    else void navigate({ to: "/epics" });
  };

  if (!projectPath) {
    return (
      <div className="flex flex-1 items-center justify-center">
        <p className="text-sm text-muted-foreground">No active project selected.</p>
      </div>
    );
  }

  return (
    <div className="flex flex-col h-full">
      <div className="flex items-center gap-3 border-b border-border px-4 py-3">
        <button
          onClick={handleCancel}
          title={workspacePath ? "Back to project" : "Back to epics"}
          className="flex items-center gap-1.5 text-sm text-muted-foreground transition-colors hover:text-foreground"
        >
          <ArrowLeft size={14} />
          Back
        </button>
        <span className="text-xs text-muted-foreground">/</span>
        <span className="font-mono text-xs text-muted-foreground">{relPath}</span>
      </div>

      <div className="flex-1 overflow-hidden p-4">
        <SpecEditor
          projectPath={projectPath}
          relPath={relPath}
          filename={filename}
          onSaved={handleCancel}
          onCancel={handleCancel}
        />
      </div>
    </div>
  );
}
