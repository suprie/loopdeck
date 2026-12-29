import { expect, test } from "@playwright/test";

const projects = Array.from({ length: 10 }, (_, index) => {
  const number = String(index + 1).padStart(2, "0");
  return {
    path: `/projects/project-${number}`,
    name: `Project ${number}`,
    description: "",
    status: "active",
    created_at: "2026-01-01T00:00:00Z",
    last_opened: `2026-02-${number}T00:00:00Z`,
    last_commit_date: null,
    last_commit_message: null,
    last_modified: null,
    uncommitted: { files: 0, added: 0, deleted: 0 },
    run_state: index === 9 ? "working" : "idle",
  };
});

const epics = [{
  slug: "repo-insights",
  title: "Repository insights",
  milestone: "0.1.0",
  status: "in_progress",
  description: "Help users see repository context.",
  dir: "repo-insights",
  prds: [{
    slug: "prd-branch-summary",
    epic: "repo-insights",
    file: "prd-branch-summary.md",
    description: "Show Git information in the project workspace.",
    status: "accepted",
    phases: [
      {
        name: "Phase 1 — Read repository status",
        loops: [{
          id: "branch-summary/read-git",
          title: "Read the active branch",
          checked: true,
          done_in_history: false,
        }],
      },
      {
        name: "Phase 2 — Show branch in workspace",
        loops: [{
          id: "branch-summary/show-branch",
          title: "Add current branch to project header",
          checked: false,
          done_in_history: false,
        }, {
          id: "branch-summary/branch-test",
          title: "Test branch display",
          checked: false,
          done_in_history: false,
        }],
      },
    ],
  }],
}];

test.beforeEach(async ({ page }) => {
  await page.addInitScript(({ projects, epics }) => {
    let callback = 0;
    window.smokeSendAttempts = 0;
    window.__TAURI_EVENT_PLUGIN_INTERNALS__ = { unregisterListener() {} };
    window.__TAURI_INTERNALS__ = {
      transformCallback: () => ++callback,
      unregisterCallback() {},
      invoke: async (command, args) => {
        switch (command) {
          case "list_projects":
            return projects;
          case "get_project":
            return projects.find((entry) => entry.path === args.path);
          case "get_epics": {
            const status = sessionStorage.getItem(`prd-status:${args.path}`);
            const projectEpics = structuredClone(epics);
            const prd = projectEpics[0].prds[0];
            if (status) prd.status = status;
            for (const loop of prd.phases.flatMap(phase => phase.loops)) {
              if (window.smokeWithoutIds) {
                loop.id = window.smokeAssignedIds?.[loop.title];
                if (!loop.id) delete loop.id;
              }
              const checked = sessionStorage.getItem(`prd-check:${args.path}:${loop.id}`);
              if (checked !== null) loop.checked = checked === "true";
            }
            return projectEpics;
          }
          case "assign_loop_id": {
            if (window.smokeAssignFails === args.loopTitle) throw { message: "The PRD changed." };
            const id = `${args.epicSlug}/${args.loopTitle.toLowerCase().replaceAll(" ", "-")}`;
            window.smokeAssignedIds = { ...window.smokeAssignedIds, [args.loopTitle]: id };
            return id;
          }
          case "toggle_prd_loop":
            sessionStorage.setItem(`prd-check:${args.path}:${args.loopId}`, String(args.checked));
            return args.checked;
          case "list_local_tasks":
            return {
              tasks: JSON.parse(sessionStorage.getItem(`tasks:${args.path}`) ?? "[]"),
              imported_board_tasks: window.smokeImportedTasks ?? null,
              import_error: null,
            };
          case "save_local_task":
          case "start_local_task":
          case "edit_local_task":
          case "delete_local_task": {
            const key = `tasks:${args.path}`;
            let tasks = JSON.parse(sessionStorage.getItem(key) ?? "[]");
            const view = tasks.find(({ task }) => task.id === args.id);
            const id = crypto.randomUUID();
            if (command === "save_local_task") {
              tasks.unshift({
                task: { id, prompt: args.prompt.trim(), placement: "backlog", checklist: [], base: null, check: null, worktree: "/tasks/worktree", attempts: [] },
                question: null,
                retained_files: null,
              });
            } else if (command === "start_local_task") {
              if (window.smokeStartFails) throw { message: "Start from a Git repository with a commit." };
              view.task.attempts.push({
                id: "attempt", status: "running", reason: null, summary: null, check_output: null, tree: null, model_completed: false, session_id: null,
                activity: [{ at: "2026-03-01T00:00:00Z", message: "Starting Codex" }],
              });
            } else if (command === "delete_local_task") {
              tasks = tasks.filter(entry => entry !== view);
            } else {
              const { edit } = args;
              if (edit.kind === "set_prompt") view.task.prompt = edit.prompt.trim();
              if (edit.kind === "move") view.task.placement = edit.placement;
              if (edit.kind === "add_check") view.task.checklist.push({ title: edit.title, checked: false });
              if (edit.kind === "set_check") view.task.checklist[edit.index].checked = edit.checked;
            }
            sessionStorage.setItem(key, JSON.stringify(tasks));
            return command === "save_local_task" ? id : null;
          }
          case "set_prd_status":
            if (args.epicSlug !== "repo-insights" || args.prdFilename !== "prd-branch-summary.md") throw new Error("Unexpected PRD");
            sessionStorage.setItem(`prd-status:${args.path}`, args.status);
            return null;
          case "get_progress_snapshot":
            if (window.smokeProgressUnavailable) throw new Error("Project progress unavailable");
            return { loops: window.smokeLoops ?? {}, epics: {}, prds: {}, unmatched: [], active_loop_id: window.smokeActiveLoop ?? null, execution_file_present: false };
          case "get_run_project_path":
            return args.path;
          case "get_run_status":
            return window.smokeRunStatuses?.[args.path] ?? { plan: null, active: false };
          case "create_run_plan": {
            const prior = window.smokeRunStatuses?.[args.path]?.plan;
            if (args.expectedPlan && (prior?.id ?? null) !== args.expectedPlan.id) {
              throw new Error("The saved run plan changed");
            }
            const plan = {
              id: "new-plan",
              project: args.path,
              created: "2026-03-01T00:00:00Z",
              consent: { draft_pr_authorized: args.draftPrAuthorized },
              budgets: args.budgets,
              environment: { worktree_kept: false },
              stall_policy: args.stallPolicy,
              wall_clock_secs: 0,
              max_concurrency: args.maxConcurrency,
              phases: args.executionIds.map(id => ({
                execution_id: id,
                status: "queued",
                interview_status: "pending",
                interview: [],
                depends_on: args.dependencies[id],
                token_usage: 0,
                wall_clock_secs: 0,
              })),
            };
            window.smokeRunStatuses = { ...window.smokeRunStatuses, [args.path]: { plan, active: false } };
            return plan;
          }
          case "skip_phase_interview": {
            const { plan } = window.smokeRunStatuses[args.path];
            plan.phases.find(phase => phase.execution_id === args.executionId).interview_status = "skipped";
            return plan;
          }
          case "queue_run": {
            const status = window.smokeRunStatuses[args.path];
            if (status.plan.id !== args.expectedPlanId) throw new Error("The saved run plan changed");
            status.active = true;
            window.smokeStartedPlan = status.plan.id;
            return null;
          }
          case "get_run_report": {
            const plan = window.smokeRunStatuses?.[args.path]?.plan;
            if (!plan) throw new Error("No saved run report");
            return {
              plan,
              phases: plan.phases.map((phase) => ({ ...phase, verdict: "pass" })),
              audit: { decision_count: 0, auto_allow_count: 0, floor_denials: [] },
              handoffs: [],
              adjudications: [],
            };
          }
          case "get_loops":
            return { current: null, next_steps: [], history: [] };
          case "agent_is_busy":
            return false;
          case "agent_send_message":
          case "agent_send_message_streaming":
            window.smokeSendAttempts += 1;
            throw new Error("Smoke tests must not send to an agent");
          case "agent_pending_permission":
            return window.smokePermission ?? null;
          case "agent_answer_permission":
            window.smokeReplies.push(args);
            await new Promise(resolve => { window.finishReply = resolve; });
            window.smokePermission = null;
            return null;
          case "get_agent_config":
          case "agent_pending_question":
          case "agent_pending_plan":
          case "plugin:event|unlisten":
            return null;
          case "plugin:event|listen":
            return args.handler;
          default:
            return [];
        }
      },
    };
  }, { projects, epics });
  await page.goto("/");
});

test("opens the board, shows the next unfinished phase, and remembers the shortlist per project", async ({ page }) => {
  const projectsList = page.getByRole("region", { name: "Projects", exact: true });
  await projectsList.getByRole("button", { name: /Project 01/ }).click();
  await expect(page.getByRole("heading", { name: "Planning board" })).toBeVisible();
  const board = page.getByRole("region", { name: "Board swimlanes" });
  await board.getByRole("button", { name: /Branch Summary/i }).click();
  const details = page.getByRole("dialog");
  await details.getByRole("button", { name: "Add to shortlist" }).click();
  await details.getByRole("button", { name: "Close" }).click();

  const next = page.getByRole("button", { name: /Up next.*Branch Summary.*Phase 2/i });
  await next.click();
  await expect(details.getByText("Add current branch to project header")).toBeVisible();
  await details.getByRole("button", { name: "Close" }).click();

  await page.evaluate(() => { window.smokeProgressUnavailable = true; });
  await page.getByRole("button", { name: "Refresh", exact: true }).click();
  await expect(page.getByRole("alert")).toContainText("Showing the last loaded board");
  await expect(board.getByRole("button", { name: /Branch Summary/i })).toBeVisible();
  await expect(next).toHaveCount(0);
  await page.evaluate(() => { window.smokeProgressUnavailable = false; });
  await page.getByRole("button", { name: "Refresh", exact: true }).click();
  await expect(next).toBeVisible();
  await page.getByRole("link", { name: "Dashboard", exact: true }).click();

  await projectsList.getByRole("button", { name: /Project 02/ }).click();
  await expect(page.getByRole("heading", { name: "Planning board" })).toBeVisible();
  await expect(board.getByRole("button", { name: /Branch Summary/i })).toBeVisible();
  await expect(next).toHaveCount(0);
  await page.getByRole("link", { name: "Dashboard", exact: true }).click();

  await projectsList.getByRole("button", { name: /Project 01/ }).click();
  await expect(next).toBeVisible();
});

test("tracks standalone tasks and PRD checks on the same board", async ({ page }) => {
  await page.getByRole("region", { name: "Projects", exact: true }).getByRole("button", { name: /Project 01/ }).click();
  await page.getByRole("button", { name: "New task", exact: true }).click();
  const dialog = page.getByRole("dialog", { name: "New task" });
  await dialog.getByLabel("What needs doing?").fill("Test onboarding");
  await dialog.getByRole("button", { name: "Save for later" }).click();
  const board = page.getByRole("region", { name: "Board swimlanes" });
  const status = board.getByRole("combobox", { name: "Status for Test onboarding" });
  await status.selectOption("active");
  const task = board.locator('[data-column="active"]').getByRole("button", { name: "Test onboarding" });
  await task.click();
  const detail = page.getByRole("dialog", { name: "Test onboarding" });
  await detail.getByLabel("Checklist item").fill("Use a real device");
  await detail.getByRole("button", { name: "Add item" }).click();
  await detail.getByRole("checkbox", { name: "Use a real device" }).check();
  await detail.getByRole("button", { name: "Close" }).click();
  await expect(task).toBeVisible();
  await expect(board.getByText("1/1 checked")).toBeVisible();
  await status.selectOption("done");
  await expect(board.locator('[data-column="done"]').getByRole("button", { name: "Test onboarding" })).toBeVisible();

  await board.getByRole("button", { name: /Branch Summary/i }).click();
  const prd = page.getByRole("dialog", { name: /Branch Summary/i });
  const checkbox = prd.getByRole("checkbox", { name: "Test branch display", exact: true });
  await checkbox.check();
  await expect(checkbox).toBeChecked();
  await expect(prd.getByRole("button", { name: /Review run/ })).toHaveCount(0);
  await checkbox.uncheck();
  await expect(checkbox).not.toBeChecked();
});

test("keeps an idea until its agent starts, then follows the agent", async ({ page }) => {
  const openProject = () => page.getByRole("region", { name: "Projects", exact: true }).getByRole("button", { name: /Project 01/ }).click();
  await openProject();
  const board = page.getByRole("region", { name: "Board swimlanes" });
  const cardIn = (column, name) => board.locator(`[data-column="${column}"]`).getByRole("button", { name });
  const newTask = page.getByRole("dialog", { name: "New task" });
  await page.getByRole("button", { name: "New task", exact: true }).click();
  await newTask.getByLabel("What needs doing?").fill("Fix the login typo");
  await newTask.getByRole("button", { name: "Close" }).click();
  await page.goto("/");
  await openProject();
  await page.getByRole("button", { name: "New task", exact: true }).click();
  await expect(newTask.getByLabel("What needs doing?")).toHaveValue("Fix the login typo");
  await page.evaluate(() => { window.smokeStartFails = true; });
  await newTask.getByRole("button", { name: "Start now" }).click();

  const detail = page.getByRole("dialog", { name: /Fix the/ });
  await expect(detail.getByRole("alert")).toContainText("Git repository with a commit");
  await detail.getByRole("textbox", { name: /^Task/ }).fill("Fix the signup typo");
  await detail.getByRole("button", { name: "Close" }).click();
  await expect(cardIn("backlog", "Fix the signup typo")).toBeVisible();
  await cardIn("backlog", "Fix the signup typo").dragTo(board.locator('tr', { hasText: "Tasks" }).locator('[data-column="shortlist"]'));
  await expect(cardIn("shortlist", "Fix the signup typo")).toBeVisible();

  await page.evaluate(() => { window.smokeStartFails = false; });
  await cardIn("shortlist", "Fix the signup typo").click();
  await detail.getByRole("button", { name: "Start with Codex" }).click();
  await expect(detail.getByRole("button", { name: "Stop" })).toBeVisible();
  await expect(detail.getByRole("textbox", { name: /^Task/ })).toHaveCount(0);
  await detail.getByRole("button", { name: "Close" }).click();
  await expect(cardIn("active", "Fix the signup typo")).toBeVisible();
  await expect(board.getByRole("combobox", { name: "Status for Fix the signup typo" })).toHaveCount(0);

  await page.evaluate(() => {
    const key = "tasks:/projects/project-01";
    const tasks = JSON.parse(sessionStorage.getItem(key));
    tasks[0].task.attempts[0].status = "ready";
    sessionStorage.setItem(key, JSON.stringify(tasks));
  });
  await expect(cardIn("review", "Fix the signup typo")).toBeVisible({ timeout: 8000 });
  await board.getByRole("combobox", { name: "Status for Fix the signup typo" }).selectOption("done");
  await expect(cardIn("done", "Fix the signup typo")).toBeVisible();
});

test("explains the task import once and deletes an idea after confirmation", async ({ page }) => {
  await page.evaluate(() => { window.smokeImportedTasks = 2; });
  await page.getByRole("region", { name: "Projects", exact: true }).getByRole("button", { name: /Project 01/ }).click();
  const notice = page.getByText(/Imported 2 tasks from/);
  await expect(notice).toBeVisible();
  await page.getByRole("button", { name: "Dismiss" }).click();
  await expect(notice).toHaveCount(0);
  await page.getByRole("button", { name: "New task", exact: true }).click();
  await page.getByRole("dialog").getByLabel("What needs doing?").fill("Forget me");
  await page.getByRole("dialog").getByRole("button", { name: "Save for later" }).click();
  const card = page.getByRole("region", { name: "Board swimlanes" }).getByRole("button", { name: "Forget me" });
  await card.click();
  await page.getByRole("dialog").getByRole("button", { name: "Delete" }).click();
  await page.getByRole("dialog").getByRole("button", { name: "Confirm delete" }).click();
  await expect(card).toHaveCount(0);
});

test("follows a pull request from review to done without editing the PRD", async ({ page }) => {
  const deliver = delivery => page.evaluate(delivery => {
    const shown = { execution: "completed", commit_reachability: "missing", pr_url: "https://github.com/o/r/pull/7", pr_checked_at: "2026-03-01T00:00:00Z" };
    window.smokeLoops = Object.fromEntries(["read-git", "show-branch", "branch-test"].map(id =>
      [`branch-summary/${id}`, { ...shown, delivery, complete: delivery === "shipped" }]));
  }, delivery);
  await deliver("in_review");
  await page.getByRole("region", { name: "Projects", exact: true }).getByRole("button", { name: /Project 01/ }).click();
  const board = page.getByRole("region", { name: "Board swimlanes" });
  const cardIn = column => board.locator(`[data-column="${column}"]`).getByRole("button", { name: /Branch Summary/i });
  await expect(cardIn("review")).toContainText("0 done · 3 in review");
  await cardIn("review").click();
  const details = page.getByRole("dialog");
  await details.getByText(/Phase 2/).first().click();
  await expect(details.getByRole("link", { name: /In review pull request for Test branch display/ })).toHaveAttribute("href", "https://github.com/o/r/pull/7");
  await expect(details.getByRole("checkbox", { name: "Test branch display", exact: true })).toBeDisabled();
  await details.getByRole("button", { name: "Close" }).click();

  await deliver("shipped");
  await page.getByRole("button", { name: "Refresh", exact: true }).click();
  await page.getByRole("checkbox", { name: /Show completed/ }).check();
  await expect(cardIn("done")).toContainText("3 done");
  expect(await page.evaluate(() => sessionStorage.getItem("prd-status:/projects/project-01"))).toBeNull();
});

test("persists dragged PRD states and moves a live manual phase out of Backlog", async ({ page }) => {
  const openProject = () => page.getByRole("region", { name: "Projects", exact: true }).getByRole("button", { name: /Project 01/ }).click();
  await openProject();
  const board = page.getByRole("region", { name: "Board swimlanes" });
  const cardIn = column => board.locator(`[data-column="${column}"]`).getByRole("button", { name: /Branch Summary/i });
  await cardIn("backlog").dragTo(board.locator('[data-column="active"]'));
  await expect(cardIn("active")).toBeVisible();
  await page.goto("/");
  await openProject();
  await expect(cardIn("active")).toBeVisible();
  await cardIn("active").click();
  const details = page.getByRole("dialog");
  await expect(details.getByRole("option", { name: "Done", exact: true })).toHaveCount(0);
  await details.getByLabel("Move to").selectOption("backlog");
  await expect(details.getByText(/Repository insights · Backlog/)).toBeVisible();
  await details.getByRole("button", { name: "Close" }).click();
  await expect(cardIn("backlog")).toBeVisible();
  await page.evaluate(() => { window.smokeActiveLoop = "branch-summary/show-branch"; });
  await expect(cardIn("active")).toContainText("Loop running", { timeout: 8000 });
  await expect(cardIn("active")).toHaveAttribute("draggable", "false");
});

test("keeps Board questions in the drawer's project conversation", async ({ page }) => {
  await page.getByRole("button", { name: /View live run/ }).click();
  const drawer = page.getByRole("dialog", { name: "Project 10" });
  const composer = drawer.getByRole("textbox", { name: "Message the project agent" });
  await composer.fill("Existing draft");
  await drawer.getByRole("button", { name: "Board", exact: true }).click();
  await drawer.getByRole("button", { name: "Repository insights", exact: true }).click();
  const epic = page.getByRole("dialog", { name: "Repository insights" });
  await epic.getByRole("textbox", { name: "Ask about this epic" }).fill("What should I check?");
  await epic.getByRole("button", { name: "Continue in Worker activity" }).click();
  await expect(composer).toHaveValue(/^Existing draft\n\nWhat should I check\?[\s\S]+repo-insights\/README\.md/);
  expect(await page.evaluate(() => window.smokeSendAttempts)).toBe(0);
});

test("offers to link delivered work instead of recommending it again", async ({ page }) => {
  await page.evaluate(() => {
    window.smokeRunStatuses = {
      "/projects/project-01": {
        active: false,
        plan: {
          id: "delivered-run",
          project: "/projects/project-01",
          created: "2026-03-01T00:00:00Z",
          consent: { draft_pr_authorized: true },
          budgets: {},
          environment: { worktree_kept: false },
          stall_policy: "continue_independent",
          wall_clock_secs: 0,
          phases: [{
            execution_id: "branch-summary/show-branch",
            status: "delivered",
            interview_status: "skipped",
            interview: [],
            depends_on: [],
            token_usage: 0,
            wall_clock_secs: 0,
          }],
        },
      },
    };
  });
  await page.getByRole("region", { name: "Projects", exact: true })
    .getByRole("button", { name: /Project 01/ }).click();
  await page.getByRole("button", { name: /Needs review.*Link delivered work/i }).click();
  await expect(page.getByRole("button", { name: /Up next/ })).toHaveCount(0);
  const review = page.getByRole("dialog");
  await expect(review.getByText("Add current branch to project header")).toBeVisible();
  await review.getByRole("textbox", { name: "Ask about this PRD" }).fill("Which PR should I link?");
  await review.getByRole("button", { name: "Continue in Worker activity" }).click();
  const draft = page.getByRole("textbox", { name: "Message the project agent" });
  await expect(draft).toHaveValue(/Which PR should I link\?[\s\S]+docs\/epics\/repo-insights\/prd-branch-summary\.md[\s\S]+Needs attention: Link delivered work/);
  expect(await page.evaluate(() => window.smokeSendAttempts)).toBe(0);
  await page.getByRole("button", { name: "Board", exact: true }).click();
  await page.getByRole("button", { name: /Needs review.*Link delivered work/i }).click();
  await review.getByRole("button", { name: "Open run queue" }).click();
  await expect(page.getByRole("tab", { name: "Live" })).toHaveAttribute("aria-selected", "true");
  await expect(page.getByRole("combobox", { name: "PRD item to link" })).toBeVisible();
});

test("asks an epic question with the selected epic's context", async ({ page }) => {
  await page.getByRole("region", { name: "Projects", exact: true })
    .getByRole("button", { name: /Project 01/ }).click();
  await page.getByRole("button", { name: "Repository insights", exact: true }).click();
  const epic = page.getByRole("dialog", { name: "Repository insights" });
  const continueButton = epic.getByRole("button", { name: "Continue in Worker activity" });
  await expect(continueButton).toBeDisabled();
  await epic.getByRole("textbox", { name: "Ask about this epic" }).fill("What should I work on first?");
  await continueButton.click();
  await expect(page.getByRole("textbox", { name: "Message the project agent" }))
    .toHaveValue(/What should I work on first\?[\s\S]+docs\/epics\/repo-insights\/README\.md/);
  expect(await page.evaluate(() => window.smokeSendAttempts)).toBe(0);
});

test("picks a phase from an epic, trims it in the PRD, and saves the selected work", async ({ page }) => {
  await page.getByRole("region", { name: "Projects", exact: true })
    .getByRole("button", { name: /Project 01/ }).click();
  await page.getByRole("button", { name: "Repository insights", exact: true }).click();
  const epic = page.getByRole("dialog", { name: "Repository insights" });
  await epic.getByText("branch summary", { exact: false }).click();
  await expect(epic.getByRole("button", { name: "Add phase to run" })).toHaveCount(0);
  await epic.getByRole("button", { name: "Run with AI", exact: true }).click();
  await epic.getByRole("button", { name: "Add phase to run" }).click();
  await epic.getByRole("button", { name: "Close" }).click();

  await page.getByRole("region", { name: "Board swimlanes" }).getByRole("button", { name: /Branch Summary/i }).click();
  const prd = page.getByRole("dialog", { name: /Branch Summary/i });
  await prd.getByRole("button", { name: "Run with AI", exact: true }).click();
  await expect(prd.getByRole("button", { name: "Include Test branch display in run" })).toHaveAttribute("aria-pressed", "true");
  await prd.getByRole("button", { name: "Include Test branch display in run" }).click();
  await prd.getByRole("button", { name: "Review run (1)" }).click();

  const planner = page.getByRole("dialog", { name: "Prepare selected work" });
  await expect(planner.getByRole("checkbox", { name: "Add current branch to project header" })).toBeChecked();
  await expect(planner.getByRole("checkbox", { name: "Test branch display" })).toHaveCount(0);
  await planner.getByRole("button", { name: "Save plan & continue" }).click();
  await planner.getByRole("button", { name: "Save for later" }).click();
  await expect(page.getByRole("tab", { name: "Live" })).toHaveAttribute("aria-selected", "true");
  expect(await page.evaluate(() => window.smokeRunStatuses["/projects/project-01"].plan.phases.map(phase => phase.execution_id)))
    .toEqual(["branch-summary/show-branch"]);
  expect(await page.evaluate(() => window.smokeStartedPlan)).toBeUndefined();
});

test("starts only the reviewed plan after pre-flight and consent", async ({ page }) => {
  await page.getByRole("region", { name: "Projects", exact: true })
    .getByRole("button", { name: /Project 01/ }).click();
  await page.getByRole("region", { name: "Board swimlanes" }).getByRole("button", { name: /Branch Summary/i }).click();
  const prd = page.getByRole("dialog", { name: /Branch Summary/i });
  await expect(prd.getByRole("button", { name: "Include Add current branch to project header in run" })).toHaveCount(0);
  await prd.getByRole("button", { name: "Run with AI", exact: true }).click();
  await prd.getByRole("button", { name: "Include Add current branch to project header in run" }).click();
  await prd.getByRole("button", { name: "Review run (1)" }).click();
  const planner = page.getByRole("dialog", { name: "Prepare selected work" });
  await planner.getByRole("button", { name: "Save plan & continue" }).click();
  await planner.getByRole("button", { name: "Skip", exact: true }).click();
  await planner.getByRole("button", { name: "Next: consent" }).click();
  const start = planner.getByRole("button", { name: "Start run now" });
  await expect(start).toBeDisabled();
  await planner.getByRole("checkbox", { name: /I consent/ }).check();
  await start.click();
  await expect(planner).toHaveCount(0);
  expect(await page.evaluate(() => window.smokeStartedPlan)).toBe("new-plan");
});

test("keeps one permission reply in flight across drawer tabs", async ({ page }) => {
  await page.getByRole("region", { name: "Projects", exact: true })
    .getByRole("button", { name: /Project 01/ }).click();
  await page.evaluate(() => {
    window.smokeReplies = [];
    window.smokePermission = { requestId: "req-1", toolName: "Bash", input: '{"command":"pwd"}' };
  });
  const sections = page.getByRole("navigation", { name: "Project sections" });
  await sections.getByRole("button", { name: "Worker activity" }).click();
  const allow = page.getByRole("button", { name: "Allow once" });
  await allow.click();
  await sections.getByRole("button", { name: "Board" }).click();
  await expect(allow).toBeDisabled();
  await page.evaluate(() => window.finishReply());
  await expect(allow).toHaveCount(0);
  expect(await page.evaluate(() => window.smokeReplies)).toMatchObject([
    { path: "/projects/project-01", requestId: "req-1", decision: { allow: true } },
  ]);
});

test("adds PRD items without IDs to a run and keeps what succeeded when one fails", async ({ page }) => {
  await page.evaluate(() => {
    window.smokeWithoutIds = true;
    window.smokeAssignFails = "Test branch display";
  });
  await page.getByRole("region", { name: "Projects", exact: true })
    .getByRole("button", { name: /Project 01/ }).click();
  await page.getByRole("region", { name: "Board swimlanes" }).getByRole("button", { name: /Branch Summary/i }).click();
  const prd = page.getByRole("dialog", { name: /Branch Summary/i });
  await prd.getByRole("button", { name: "Run with AI", exact: true }).click();
  await expect(prd.getByRole("status")).toContainText("add the phase or individual items");
  expect(await page.evaluate(() => window.smokeAssignedIds)).toBeUndefined();

  await prd.getByRole("button", { name: "Add phase to run" }).click();
  await expect(prd.getByRole("alert")).toContainText("The PRD changed.");
  await expect(prd.getByRole("button", { name: "Review run (1)" })).toBeEnabled();
  await page.evaluate(() => { window.smokeAssignFails = undefined; });
  await prd.getByRole("button", { name: "Include Test branch display in run" }).click();
  await prd.getByRole("button", { name: "Review run (2)" }).click();

  const planner = page.getByRole("dialog", { name: "Prepare selected work" });
  await planner.getByRole("button", { name: "Save plan & continue" }).click();
  await planner.getByRole("button", { name: "Save for later" }).click();
  expect(await page.evaluate(() => window.smokeRunStatuses["/projects/project-01"].plan.phases.map(phase => phase.execution_id)))
    .toEqual(["repo-insights/add-current-branch-to-project-header", "repo-insights/test-branch-display"]);
});

test("says when a PRD has nothing to run", async ({ page }) => {
  await page.evaluate(() => {
    window.smokeLoops = Object.fromEntries(["show-branch", "branch-test"].map(id =>
      [`branch-summary/${id}`, { execution: "completed", delivery: "in_review", complete: false }]));
  });
  await page.getByRole("region", { name: "Projects", exact: true })
    .getByRole("button", { name: /Project 01/ }).click();
  await page.getByRole("region", { name: "Board swimlanes" }).getByRole("button", { name: /Branch Summary/i }).click();
  const prd = page.getByRole("dialog", { name: /Branch Summary/i });
  await prd.getByRole("button", { name: "Run with AI", exact: true }).click();
  await expect(prd.getByRole("status")).toContainText("nothing to run here");
});
