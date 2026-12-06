use super::ResolvedBudgets;
use crate::error::AppError;
use crate::limits;
use crate::runplan::{RunBudgets, RunPlan};
use std::time::{Duration, Instant};

pub(crate) fn validate_budgets(budgets: &RunBudgets) -> Result<(), AppError> {
    for (name, value) in [
        ("per-phase token cap", budgets.per_phase_token_cap),
        (
            "per-phase wall-clock cap",
            budgets.per_phase_wall_clock_secs,
        ),
        (
            "total-run wall-clock cap",
            budgets.total_run_wall_clock_secs,
        ),
    ] {
        if value == Some(0) {
            return Err(AppError::RunPlan(format!(
                "{name} must be greater than zero"
            )));
        }
    }
    Ok(())
}

pub(crate) fn resolved_phase_token_cap(plan: &RunPlan) -> u64 {
    plan.budgets
        .per_phase_token_cap
        .unwrap_or(limits::DEFAULT_RUN_PHASE_TOKEN_CAP)
}

pub(crate) fn resolved_phase_timeout(plan: &RunPlan) -> Duration {
    Duration::from_secs(
        plan.budgets
            .per_phase_wall_clock_secs
            .unwrap_or(limits::DEFAULT_RUN_PHASE_WALL_CLOCK_SECS),
    )
}

pub(crate) fn resolved_run_timeout(plan: &RunPlan) -> Duration {
    Duration::from_secs(
        plan.budgets
            .total_run_wall_clock_secs
            .unwrap_or(limits::DEFAULT_RUN_TOTAL_WALL_CLOCK_SECS),
    )
}

pub(super) fn resolved_budgets(plan: &RunPlan) -> ResolvedBudgets {
    ResolvedBudgets {
        phase_token_cap: resolved_phase_token_cap(plan),
        phase_wall_clock_secs: resolved_phase_timeout(plan).as_secs(),
        run_wall_clock_secs: resolved_run_timeout(plan).as_secs(),
    }
}

pub(crate) struct RunClock {
    saved_elapsed: Duration,
    started: Instant,
}

impl RunClock {
    pub(crate) fn new(saved_elapsed: Duration) -> Self {
        Self {
            saved_elapsed,
            started: Instant::now(),
        }
    }

    pub(crate) fn elapsed(&self) -> Duration {
        self.saved_elapsed.saturating_add(self.started.elapsed())
    }

    pub(crate) fn remaining(&self, cap: Duration) -> Duration {
        cap.saturating_sub(self.elapsed())
    }
}
