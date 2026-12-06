use crate::error::AppError;
use crate::persist;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use tracing::debug;
use uuid::Uuid;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum AgentHarness {
    #[default]
    Claude,
    Codex,
}

fn is_default_harness(harness: &AgentHarness) -> bool {
    *harness == AgentHarness::Claude
}

/// Per-role permission rules layered above the destructive floor
/// (`prd-role-foundations` Phase 3).
///
/// Rules only ever *grant* autonomy — they let a chartered role skip the
/// manual-approval card for tool calls they explicitly cover. They can never
/// weaken the destructive floor, and they never *deny* anything the base
/// policy would allow.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct RoleRules {
    /// Tool names the role may run without confirmation (e.g. `Edit`,
    /// `mcp__github__get_issue`). Case-sensitive: harnesses emit tool names
    /// in their own canonical casing.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tools: Vec<String>,
    /// Bash command allow-patterns. A pattern matches either the exact
    /// command or, when it ends in `*`, the prefix up to a word boundary —
    /// `cargo test*` matches `cargo test` and `cargo test --all` but not
    /// `cargo testday`. Compound commands (`a && b`, pipes) only match when
    /// *every* stage matches some pattern, so a covered prefix can not smuggle
    /// an uncovered second command past the card.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bash_allow: Vec<String>,
}

/// Role charter (`prd-role-foundations`): the identity a roster entry carries
/// beyond its connection settings — persona, allowed skills, and output
/// contract — injected into every session spawned for that agent so the same
/// connection profile behaves as a staffed role.
///
/// Entirely optional (ADR-3): an entry without a charter stays a plain
/// connection profile and nothing is injected. Flattened into
/// `NamedAgentConfig` so the YAML/IPC shape stays flat (`persona_prompt`,
/// `allowed_skills`, `output_contract` beside `model`).
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct RoleCharter {
    /// Persona / system-prompt prose. Starts with the role's identity
    /// ("You are the QA agent…").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub persona_prompt: Option<String>,
    /// Skill names the role works with (referenced by name; the app does not
    /// push skill files at runtime — see the PRD non-goals). Suggestive, not
    /// binding.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allowed_skills: Option<Vec<String>>,
    /// Output contract prose (how the role must shape its final answer).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_contract: Option<String>,
    /// Optional per-role permission rules above the destructive floor.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rules: Option<RoleRules>,
}

impl RoleCharter {
    /// Whether the charter carries no injectable content. Empty charters are
    /// skipped at spawn time — a blank charter must not add noise to the
    /// instruction space. `rules` is not injectable content — a rules-only
    /// charter renders nothing but still governs the permission policy.
    pub fn is_empty(&self) -> bool {
        self.persona_prompt
            .as_deref()
            .is_none_or(|p| p.trim().is_empty())
            && self.allowed_skills.as_ref().is_none_or(Vec::is_empty)
            && self
                .output_contract
                .as_deref()
                .is_none_or(|c| c.trim().is_empty())
    }

    /// Render the charter as one prompt block. Shared by both harness
    /// adapters on the `HarnessAdapter` spawn path — Claude appends the
    /// rendered block via `--append-system-prompt`, Codex prepends it to the
    /// first task prompt — so the charter reads identically regardless of the
    /// harness a role is configured against.
    pub fn render(&self) -> String {
        let mut block = String::from("# Role charter\n");
        if let Some(persona) = self
            .persona_prompt
            .as_deref()
            .map(str::trim)
            .filter(|p| !p.is_empty())
        {
            block.push_str("\n## Persona\n\n");
            block.push_str(persona);
            block.push('\n');
        }
        if let Some(skills) = self
            .allowed_skills
            .as_ref()
            .filter(|skills| !skills.is_empty())
        {
            block.push_str("\n## Allowed skills\n\n");
            for skill in skills {
                block.push_str("- ");
                block.push_str(skill.trim());
                block.push('\n');
            }
        }
        if let Some(contract) = self
            .output_contract
            .as_deref()
            .map(str::trim)
            .filter(|c| !c.is_empty())
        {
            block.push_str("\n## Output contract\n\n");
            block.push_str(contract);
            block.push('\n');
        }
        block
    }

    /// Normalize editor input: trim prose, drop empty strings, drop empty
    /// skill names, and collapse an all-empty charter back to default so a
    /// cleared field disappears from `config.yaml` instead of persisting as
    /// `""` / `[]`. `rules` passes through untouched — it is edited through
    /// its own surface, not the charter prose editor.
    pub fn normalized(self) -> Self {
        let prose = |value: Option<String>| {
            value
                .map(|text| text.trim().to_owned())
                .filter(|text| !text.is_empty())
        };
        let allowed_skills = self.allowed_skills.map(|skills| {
            skills
                .into_iter()
                .map(|skill| skill.trim().to_owned())
                .filter(|skill| !skill.is_empty())
                .collect::<Vec<_>>()
        });
        Self {
            persona_prompt: prose(self.persona_prompt),
            output_contract: prose(self.output_contract),
            allowed_skills: match allowed_skills {
                Some(skills) if skills.is_empty() => None,
                other => other,
            },
            rules: self.rules,
        }
    }
}

#[derive(Clone, Serialize, Deserialize, Default)]
pub struct AgentConfig {
    #[serde(default, skip_serializing_if = "is_default_harness")]
    pub harness: AgentHarness,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auth_token: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// Presence flag for a token stored in the local secrets file (`secrets`
    /// module).
    ///
    /// Populated *only* on the `get_agent_config` read path so the UI can show
    /// a "token stored" affordance without the plaintext ever crossing to the
    /// renderer. It is **never** persisted to `config.yaml`: every path that
    /// saves the config leaves it `false` (the default), so
    /// `skip_serializing_if = "is_false"` keeps it out of the file. It is also
    /// ignored on the `set_agent_config` write path, where presence is always
    /// recomputed from the secrets file.
    #[serde(default, skip_serializing_if = "is_false")]
    pub has_auth_token: bool,
    /// Role charter for the spawn paths. The persisted home of the charter is
    /// `NamedAgentConfig` (flattened there — Phase 1's YAML/IPC shape); this
    /// field is an in-memory carrier only. Config resolution
    /// (`resolve_agent_config*`) copies the roster entry's charter here so
    /// every spawn path (interactive, run-queue, multi-agent), which all take
    /// `&AgentConfig`, sees the role identity without signature changes.
    /// `#[serde(skip)]` also makes connection-settings edits structurally
    /// incapable of clobbering a charter (PR #101's contract).
    #[serde(skip)]
    pub charter: Option<RoleCharter>,
}

impl std::fmt::Debug for AgentConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AgentConfig")
            .field("harness", &self.harness)
            .field("base_url", &self.base_url)
            .field("model", &self.model)
            .field(
                "auth_token",
                if self.auth_token.is_some() {
                    &"***REDACTED***"
                } else {
                    &"None"
                },
            )
            .field("effort", &self.effort)
            .field("has_auth_token", &self.has_auth_token)
            .field("charter", &self.charter)
            .finish()
    }
}

/// A reusable agent definition in the global roster.
///
/// The identifier is a UUID generated once at creation time and is the stable
/// key used by loop assignments and the per-agent secrets store.  `name` is a
/// user-facing label and may change, but is unique case-insensitively within a
/// registry. `config` is flattened so the IPC/YAML shape remains pleasantly
/// small (`id`, `name`, `harness`, `model`, …) and never contains a token.
/// `charter` flattens the same way, so an old `config.yaml` without charter
/// keys loads unchanged (charter defaults to empty).
#[derive(Clone, Serialize, Deserialize)]
pub struct NamedAgentConfig {
    pub id: String,
    pub name: String,
    #[serde(flatten)]
    pub config: AgentConfig,
    #[serde(flatten)]
    pub charter: RoleCharter,
}

// The singleton-to-roster migration must survive a crash between writing the
// UUID-scoped secret and saving config.yaml. A random id would orphan the
// secret on restart, so every legacy singleton deterministically maps to this
// valid, reserved UUID. User-created entries continue to use UUID v4.
const LEGACY_DEFAULT_AGENT_ID: &str = "00000000-0000-4000-8000-000000000001";

impl std::fmt::Debug for NamedAgentConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NamedAgentConfig")
            .field("id", &self.id)
            .field("name", &self.name)
            .field("config", &self.config)
            .field("charter", &self.charter)
            .finish()
    }
}

impl NamedAgentConfig {
    pub fn new(name: String, config: AgentConfig) -> Result<Self, AppError> {
        Ok(Self {
            id: Uuid::new_v4().to_string(),
            name: normalize_agent_name(&name)?,
            config: scrub_agent_config(config),
            charter: RoleCharter::default(),
        })
    }

    fn validate(&self) -> Result<(), AppError> {
        Uuid::parse_str(&self.id).map_err(|_| {
            AppError::Config(format!("agent config id '{}' is not a valid UUID", self.id))
        })?;
        normalize_agent_name(&self.name)?;
        Ok(())
    }
}

fn normalize_agent_name(name: &str) -> Result<String, AppError> {
    let name = name.trim();
    if name.is_empty() {
        return Err(AppError::Config("agent config name cannot be empty".into()));
    }
    if name.chars().count() > 120 {
        return Err(AppError::Config(
            "agent config name must be 120 characters or fewer".into(),
        ));
    }
    Ok(name.to_string())
}

fn scrub_agent_config(mut config: AgentConfig) -> AgentConfig {
    config.auth_token = None;
    config.has_auth_token = false;
    // The charter's persisted home is `NamedAgentConfig::charter`; drop any
    // stale in-memory carrier so the two can never diverge on creation.
    config.charter = None;
    config
}

/// High-level project status. Serialized to lowercase strings for the
/// frontend (matching `RunState`). Aliases accept the legacy PascalCase
/// form so configs written before this normalization still deserialize.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ProjectStatus {
    #[default]
    #[serde(alias = "Active")]
    Active,
    #[serde(alias = "Archived")]
    Archived,
    #[serde(alias = "NonActive")]
    NonActive,
    #[serde(alias = "Warning")]
    Warning,
}

/// Aggregate uncommitted change stats for a project's working tree. Mirrors
/// `git::UncommittedStats` but defined here to avoid a circular dependency
/// (`git` doesn't depend on `config`, and serde serializes this 1:1).
#[derive(Debug, Clone, Copy, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct UncommittedStats {
    #[serde(default)]
    pub files: u32,
    #[serde(default)]
    pub added: u32,
    #[serde(default)]
    pub deleted: u32,
}

impl From<crate::git::UncommittedStats> for UncommittedStats {
    fn from(s: crate::git::UncommittedStats) -> Self {
        Self {
            files: s.files,
            added: s.added,
            deleted: s.deleted,
        }
    }
}

/// Live agent run state for a project. Ephemeral — derived from `AppState`
/// (live session + pending approvals/questions) on each `list_projects` call,
/// not persisted to YAML. Serializes to lowercase strings for the frontend.
///
/// - `Idle` — no live session, or session exists but no turn is in flight.
/// - `Working` — a streaming agent turn is in flight right now.
/// - `Waiting` — the in-flight turn is parked awaiting the user (a manual
///   permission approval or an `AskUserQuestion` answer).
/// - `Done` — the most recent turn finished recently (transient UI affordance).
#[derive(Debug, Clone, Copy, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum RunState {
    #[default]
    Idle,
    Working,
    Waiting,
    Done,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectEntry {
    pub path: PathBuf,
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub status: ProjectStatus,
    #[serde(default)]
    /// High-level summary of .loopdeck/current-loop.md (≤100 chars by convention).
    pub current_loop: Option<String>,
    pub last_opened: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    /// ISO 8601 timestamp of the last git commit (refreshed on startup).
    #[serde(default)]
    pub last_commit_date: Option<String>,
    #[serde(default)]
    pub last_commit_message: Option<String>,
    /// ISO 8601 timestamp of the most recently modified file (refreshed on startup).
    #[serde(default)]
    pub last_modified: Option<String>,
    /// Uncommitted working-tree diff stats (refreshed on startup/rescan).
    /// Older configs without this field deserialize to all-zero.
    #[serde(default)]
    pub uncommitted: UncommittedStats,
    /// Live agent run state. Ephemeral — derived at read time, not persisted.
    /// Older configs without this field deserialize to `Idle`.
    #[serde(default, skip_serializing_if = "is_run_state_idle")]
    pub run_state: RunState,
    /// Per-project autonomous mode: when true, the agent self-approves
    /// floor-clearing tool calls (Edit/Write, safe Bash, MCP, WebFetch) so
    /// loops run unattended. The destructive floor still applies. Older
    /// configs without this field deserialize to `false` (confirm-changes).
    /// `skip_serializing_if` keeps the registry tidy for the common case.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub autonomous: bool,
    /// Pinned to the rail (`prd-rail-corridor-shell` Phase 1): past 5
    /// registered projects, only pinned projects (plus a fixed overflow door)
    /// show in the 72px rail. Per-machine, stored in the global registry —
    /// not synced. Older configs without this field deserialize to `false`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub pinned: bool,
    /// Total `## Next Steps` checklist items parsed from `.loopdeck/loops.md`.
    /// Re-read at every `list_projects`/`import_project` call (same treatment
    /// as `current_loop`: doesn't gate whether a save happens, but is always
    /// serialized — including `0` — since the frontend's `next_steps_done`
    /// interpolation needs both fields present on every IPC response, not
    /// just when non-zero.
    #[serde(default)]
    pub next_steps_total: usize,
    /// Checked (`- [x]`) items within `next_steps_total`. Same treatment as
    /// `next_steps_total` — always serialized, never skipped when zero.
    #[serde(default)]
    pub next_steps_done: usize,
}

/// serde `skip_serializing_if` predicate: omit `run_state` when `Idle` so the
/// ephemeral field doesn't clutter the persisted YAML.
fn is_run_state_idle(state: &RunState) -> bool {
    matches!(state, RunState::Idle)
}

/// serde `skip_serializing_if` predicate for `AgentConfig::has_auth_token`:
/// omit the secrets-file-presence flag when false so it never clutters the
/// persisted YAML — it is only ever `true` on the transient `get_agent_config`
/// response clone, never on the config held in `Mutex<GlobalConfig>`.
fn is_false(b: &bool) -> bool {
    !b
}

impl Default for ProjectEntry {
    fn default() -> Self {
        Self {
            path: PathBuf::new(),
            name: String::new(),
            description: String::new(),
            status: ProjectStatus::Active,
            current_loop: None,
            last_opened: None,
            created_at: Utc::now(),
            last_commit_date: None,
            last_commit_message: None,
            last_modified: None,
            uncommitted: UncommittedStats::default(),
            run_state: RunState::Idle,
            autonomous: false,
            pinned: false,
            next_steps_total: 0,
            next_steps_done: 0,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Settings {
    #[serde(default = "default_scan_depth")]
    pub scan_depth: u8,
}

fn default_scan_depth() -> u8 {
    5
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            scan_depth: default_scan_depth(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct GlobalConfig {
    /// Legacy singleton retained only long enough to migrate existing
    /// registries. New saves omit it once migration has run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<AgentConfig>,
    /// Reusable named agents keyed by their immutable UUID `id`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub agents: Vec<NamedAgentConfig>,
    /// UUID of the roster entry used by legacy single-agent paths.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_agent_id: Option<String>,
    #[serde(default)]
    pub projects: Vec<ProjectEntry>,
    #[serde(default)]
    pub settings: Settings,
}

impl GlobalConfig {
    /// Return the selected default roster entry, falling back to the first
    /// entry when reading an older roster that predates `default_agent_id`.
    pub fn default_named_agent_config(&self) -> Option<&NamedAgentConfig> {
        self.default_agent_id
            .as_deref()
            .and_then(|id| self.find_agent_config(id))
            .or_else(|| self.agents.first())
    }

    pub fn find_agent_config(&self, id: &str) -> Option<&NamedAgentConfig> {
        self.agents.iter().find(|agent| agent.id == id)
    }

    pub fn find_agent_config_mut(&mut self, id: &str) -> Option<&mut NamedAgentConfig> {
        self.agents.iter_mut().find(|agent| agent.id == id)
    }

    pub fn create_agent_config(
        &mut self,
        name: String,
        config: AgentConfig,
    ) -> Result<NamedAgentConfig, AppError> {
        self.ensure_unique_agent_name(&name, None)?;
        let agent = NamedAgentConfig::new(name, config)?;
        if self.default_agent_id.is_none() {
            self.default_agent_id = Some(agent.id.clone());
        }
        self.agents.push(agent.clone());
        Ok(agent)
    }

    pub fn update_agent_config(
        &mut self,
        id: &str,
        name: String,
        config: AgentConfig,
    ) -> Result<NamedAgentConfig, AppError> {
        Uuid::parse_str(id)
            .map_err(|_| AppError::Config(format!("agent config id '{id}' is not a valid UUID")))?;
        self.ensure_unique_agent_name(&name, Some(id))?;
        let agent = self
            .find_agent_config_mut(id)
            .ok_or_else(|| AppError::Config(format!("agent config '{id}' was not found")))?;
        agent.name = normalize_agent_name(&name)?;
        agent.config = scrub_agent_config(config);
        Ok(agent.clone())
    }

    /// Replace a roster entry's role charter wholesale (None clears a field;
    /// an all-empty charter removes the role identity). Connection settings
    /// and the UUID are untouched.
    pub fn update_agent_charter(
        &mut self,
        id: &str,
        charter: RoleCharter,
    ) -> Result<NamedAgentConfig, AppError> {
        Uuid::parse_str(id)
            .map_err(|_| AppError::Config(format!("agent config id '{id}' is not a valid UUID")))?;
        let agent = self
            .find_agent_config_mut(id)
            .ok_or_else(|| AppError::Config(format!("agent config '{id}' was not found")))?;
        agent.charter = charter;
        Ok(agent.clone())
    }

    /// Delete an entry and return the removed value. If it was the default,
    /// the oldest remaining entry becomes default (or no default remains).
    pub fn delete_agent_config(&mut self, id: &str) -> Result<NamedAgentConfig, AppError> {
        Uuid::parse_str(id)
            .map_err(|_| AppError::Config(format!("agent config id '{id}' is not a valid UUID")))?;
        let index = self
            .agents
            .iter()
            .position(|agent| agent.id == id)
            .ok_or_else(|| AppError::Config(format!("agent config '{id}' was not found")))?;
        let deleted = self.agents.remove(index);
        if self.default_agent_id.as_deref() == Some(id) {
            self.default_agent_id = self.agents.first().map(|agent| agent.id.clone());
        }
        Ok(deleted)
    }

    pub fn set_default_agent_config(&mut self, id: &str) -> Result<NamedAgentConfig, AppError> {
        let agent = self
            .find_agent_config(id)
            .ok_or_else(|| AppError::Config(format!("agent config '{id}' was not found")))?
            .clone();
        agent.validate()?;
        self.default_agent_id = Some(id.to_string());
        Ok(agent)
    }

    fn ensure_unique_agent_name(
        &self,
        name: &str,
        except_id: Option<&str>,
    ) -> Result<(), AppError> {
        let normalized = normalize_agent_name(name)?;
        if self.agents.iter().any(|agent| {
            Some(agent.id.as_str()) != except_id
                && agent.name.to_lowercase() == normalized.to_lowercase()
        }) {
            return Err(AppError::Config(format!(
                "an agent config named '{normalized}' already exists"
            )));
        }
        Ok(())
    }

    /// Convert the old singleton configuration into one named default entry.
    /// This only changes memory; callers persist the returned `true` result.
    /// It is idempotent: once `agent` is absent, subsequent calls are no-ops.
    pub fn migrate_legacy_agent_to_roster(&mut self) -> Result<bool, AppError> {
        let Some(legacy) = self.agent.take() else {
            return Ok(false);
        };
        if !self.agents.is_empty() {
            // A manually-created roster wins. Do not discard the legacy
            // singleton; retain it so a later manual recovery remains possible.
            self.agent = Some(legacy);
            return Ok(false);
        }
        // Keep a legacy plaintext token in memory just long enough for the
        // caller's immediately-following secrets migration to move it. The
        // public roster CRUD constructors always scrub tokens.
        let legacy_token = legacy.auth_token.clone().filter(|token| !token.is_empty());
        let mut entry = NamedAgentConfig::new("Default".into(), legacy)?;
        entry.id = LEGACY_DEFAULT_AGENT_ID.to_string();
        entry.config.auth_token = legacy_token;
        self.default_agent_id = Some(entry.id.clone());
        self.agents.push(entry);
        Ok(true)
    }
    /// Load global config from the platform config dir —
    /// `~/Library/Application Support/com.loopdeck.LoopDeck/config.yaml` on
    /// macOS (`~/.config/loopdeck/config.yaml` is the headless/Linux fallback).
    ///
    /// Recovery order (PRD FR2):
    /// 1. Primary missing → fresh default (first launch).
    /// 2. Primary parses → load it.
    /// 3. Primary malformed → try the `.bak`. If it parses, load it and warn.
    ///    The malformed primary is NOT overwritten.
    /// 4. Both malformed/missing → `Err`. The caller MUST NOT silently
    ///    overwrite the malformed primary with a fresh default — the file is
    ///    preserved for manual recovery.
    pub fn load() -> Result<Self, AppError> {
        let config_path = Self::config_path()?;
        Self::load_from_path(&config_path)
    }

    /// Test-friendly inner: same recovery logic as [`load`] but takes an
    /// explicit primary path. The backup path is derived via [`backup_path`].
    pub(crate) fn load_from_path(config_path: &Path) -> Result<Self, AppError> {
        let backup = backup_path(config_path);

        // Primary missing entirely → first launch.
        if !config_path.exists() {
            return Ok(Self::default());
        }

        let contents = std::fs::read_to_string(config_path)?;
        match serde_yaml::from_str::<GlobalConfig>(&contents) {
            Ok(config) => Ok(config),
            Err(primary_err) => {
                // Primary is malformed. Do NOT overwrite it. Try the backup.
                tracing::warn!(
                    "malformed registry at {}: {primary_err}",
                    config_path.display()
                );
                if backup.exists() {
                    let backup_contents = std::fs::read_to_string(&backup)?;
                    match serde_yaml::from_str::<GlobalConfig>(&backup_contents) {
                        Ok(config) => {
                            tracing::warn!(
                                "recovered registry from backup at {}",
                                backup.display()
                            );
                            return Ok(config);
                        }
                        Err(backup_err) => {
                            tracing::warn!(
                                "backup at {} also malformed: {backup_err}",
                                backup.display()
                            );
                        }
                    }
                }
                // Both missing/malformed — surface the error, preserve the
                // primary for manual recovery.
                Err(AppError::Config(format!(
                    "registry at {} is malformed and no valid backup was found; \
                     the file has been preserved for manual recovery. Parse error: {primary_err}",
                    config_path.display()
                )))
            }
        }
    }

    /// Save global config to the platform config dir —
    /// `~/Library/Application Support/com.loopdeck.LoopDeck/config.yaml` on
    /// macOS (`~/.config/loopdeck/config.yaml` is the headless/Linux fallback).
    ///
    /// Crash-safe via [`persist::atomic_write`] (temp + fsync + same-dir
    /// rename). Before overwriting, copies the existing primary to
    /// `config.yaml.bak` so a malformed future primary can be recovered from
    /// the backup.
    ///
    /// Also applies an owner-only permission floor (0600 on Unix) as
    /// defense-in-depth: the auth token itself lives in the local secrets file
    /// now (see `secrets`), but this file still holds provider config, so we
    /// don't rely on the process umask to keep it private.
    pub fn save(&self) -> Result<(), AppError> {
        let config_path = Self::config_path()?;
        self.save_to_path(&config_path)
    }

    /// Test-friendly inner: same atomic-write + backup logic as [`save`] but
    /// takes an explicit primary path.
    pub(crate) fn save_to_path(&self, config_path: &Path) -> Result<(), AppError> {
        // Preserve the current primary as last-known-good before overwriting.
        // Best-effort: a missing primary (first launch) or a backup failure
        // is logged but doesn't abort the save — the primary is the source of
        // truth, the backup is a recovery floor.
        if config_path.exists() {
            let backup = backup_path(config_path);
            if let Err(e) = std::fs::copy(config_path, &backup) {
                tracing::warn!(
                    "failed to update registry backup at {}: {e}",
                    backup.display()
                );
            }
        }

        let contents = serde_yaml::to_string(self)?;
        persist::atomic_write(config_path, &contents)?;
        restrict_file_perms(config_path);

        Ok(())
    }

    /// Migrate the legacy singleton and any plaintext credentials into the
    /// UUID-keyed roster and per-agent secrets files.
    ///
    /// Returns:
    /// - `Ok(true)` — the caller should save; a legacy field or plaintext
    ///   token was scrubbed from the registry.
    /// - `Ok(false)` — no registry change was needed.
    /// - `Err` — a token was present but the secrets file write failed. The
    ///   plaintext is restored in memory rather than silently lost.
    pub fn migrate_auth_token_to_secrets_file(&mut self) -> Result<bool, AppError> {
        let mut changed = self.migrate_legacy_agent_to_roster()?;
        let default_id = self
            .default_named_agent_config()
            .map(|agent| agent.id.clone());

        for agent in &mut self.agents {
            let Some(token) = agent.config.auth_token.take() else {
                continue;
            };
            if token.is_empty() {
                // Empty legacy values are not credentials; retain prior
                // behaviour by keeping them in memory until the next edit.
                agent.config.auth_token = Some(token);
                continue;
            }
            if let Err(e) = crate::secrets::store_agent_auth_token(&agent.id, &token) {
                agent.config.auth_token = Some(token);
                return Err(e);
            }
            changed = true;
            debug!(agent_id = %agent.id, "migrated plaintext auth token to per-agent secrets file");
        }

        // The old singleton file belongs to the selected default entry. Copy
        // rather than overwrite so a token explicitly stored for that UUID
        // always wins. This is safe to repeat after a crash.
        if let Some(id) = default_id {
            changed |= crate::secrets::migrate_legacy_auth_token_to_agent(&id)?;
        }
        Ok(changed)
    }

    /// Find a project entry by path.
    pub fn find_by_path(&self, path: &Path) -> Option<&ProjectEntry> {
        self.projects.iter().find(|p| p.path == path)
    }

    /// Find a project entry by path (mutable).
    pub fn find_by_path_mut(&mut self, path: &Path) -> Option<&mut ProjectEntry> {
        self.projects.iter_mut().find(|p| p.path == path)
    }

    pub fn remove_project(&mut self, path: &Path) -> bool {
        let len_before = self.projects.len();
        self.projects.retain(|p| p.path != path);
        self.projects.len() < len_before
    }

    /// Add a project to the registry. Returns error if already registered.
    pub fn add_project(&mut self, entry: ProjectEntry) -> Result<(), AppError> {
        if self.find_by_path(&entry.path).is_some() {
            return Err(AppError::ProjectAlreadyExists(
                entry.path.display().to_string(),
            ));
        }
        self.projects.push(entry);
        Ok(())
    }

    /// Path to the config directory. Platform-resolved via
    /// `directories::ProjectDirs::config_dir()`: `~/Library/Application
    /// Support/com.loopdeck.LoopDeck/` on macOS, `~/.config/loopdeck/` on
    /// Linux / as the headless fallback.
    pub fn config_dir() -> Result<PathBuf, AppError> {
        let dir = directories::ProjectDirs::from("com", "loopdeck", "LoopDeck")
            .map(|dirs| dirs.config_dir().to_path_buf())
            .or_else(|| {
                // Fallback: use ~/.config/loopdeck if XDG resolution fails
                dirs_fallback()
            })
            .ok_or_else(|| AppError::Config("Could not determine config directory".into()))?;
        Ok(dir)
    }

    /// Full path to the config file: `<config_dir>/config.yaml`
    pub fn config_path() -> Result<PathBuf, AppError> {
        Ok(Self::config_dir()?.join("config.yaml"))
    }
}

/// Lock the config file down to owner-only. Best-effort: a failure here is
/// logged but not fatal (the file's contents are no longer secret once the
/// auth token has moved to the local secrets file; this is defense-in-depth).
#[cfg(unix)]
fn restrict_file_perms(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    if let Err(e) = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)) {
        tracing::warn!("failed to set 0600 on {}: {e}", path.display());
    }
}

/// No-op on non-Unix: the config file lives under `%APPDATA%` / `~/Library`,
/// which the OS already scopes to the current user via ACLs. There is no
/// portable `chmod` equivalent.
#[cfg(not(unix))]
fn restrict_file_perms(_path: &Path) {}

/// Sibling `.bak` path for a registry primary: `config.yaml` → `config.yaml.bak`.
/// Lives in the same directory so a cross-device rename can never be an issue.
fn backup_path(primary: &Path) -> PathBuf {
    let mut name = primary
        .file_name()
        .expect("registry path has a file name")
        .to_os_string();
    name.push(".bak");
    primary.with_file_name(name)
}

/// Fallback to `~/.config/loopdeck` using the `dirs` crate (part of `directories`).
fn dirs_fallback() -> Option<PathBuf> {
    let home = dirs_sys_fallback()?;
    Some(home.join(".config").join("loopdeck"))
}

fn dirs_sys_fallback() -> Option<PathBuf> {
    std::env::var("HOME")
        .or_else(|_| {
            std::env::var("USERPROFILE").or_else(|_| {
                let drive = std::env::var("HOMEDRIVE").unwrap_or_default();
                let path = std::env::var("HOMEPATH").unwrap_or_default();
                Ok::<String, std::env::VarError>(format!("{drive}{path}"))
            })
        })
        .ok()
        .map(PathBuf::from)
}

/// Derive project status from git date freshness stored on the entry.
/// Tries `last_commit` first, falls back to `last_modified`.
/// 0–6 days → Active, 7–30 days → Warning, 30+ → NonActive.
pub fn update_project_status(project: &mut ProjectEntry) {
    let now = Utc::now();
    let date_str = project
        .last_commit_date
        .as_deref()
        .or(project.last_modified.as_deref());

    if let Some(date_str) = date_str {
        debug!("Last activity: {}", date_str);
        if let Ok(date) = DateTime::parse_from_rfc3339(date_str) {
            let days = now
                .signed_duration_since(date.with_timezone(&Utc))
                .num_days();
            project.status = match days {
                0..=6 => ProjectStatus::Active,
                7..=30 => ProjectStatus::Warning,
                _ => ProjectStatus::NonActive,
            };
            debug!(
                "status: {:?} ({} days since last activity)",
                project.status, days
            );
        }
    }
}

#[cfg(test)]
mod tests;
