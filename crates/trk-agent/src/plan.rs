//! Pure schema-2 run-plan compilation. The caller supplies prospective session
//! paths and Git facts; compiling never discovers executables or prepares a session.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize, Serializer};
use serde_json::{Value, json};
use trk_core::config_v2::catalog::{ActiveType, Catalog};
use trk_core::config_v2::effective::{
    EffectiveAgent, EffectiveComputeProfile, EffectiveHarness, EffectiveIssueType,
    EffectiveLanding, EffectiveLandingBinding, EffectiveWorkflow, Field, Resolver,
};
use trk_core::config_v2::effective_settings::SettingOrigin;
use trk_core::config_v2::gate_discovery::{self, GateDiscovery, GateWorkspace};
use trk_core::config_v2::graph::{
    GraphError, ImportGraph, ResolvedReference, ResourceKind, SourceLocation,
};
use trk_core::config_v2::resources::BundleId;
use trk_core::config_v2::{
    Deliverable, Harness, Integration, Name, Reasoning, RepositoryPolicy, ToolPolicy, Workspace,
};
use trk_core::context::RunPaths;
use trk_core::error::{Code, Error, Result};
use trk_core::model::Epic;

use crate::plan_harness::{self, LowerInput, LoweredHarness};
use crate::plan_prompt::{PlanRenderer, RenderedFragment};
use crate::prompt;

#[derive(Debug, Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Difficulty {
    Small,
    Standard,
    Hard,
}

/// Overrides change only their own binding. References use the project manifest's
/// public namespace, not filenames or the selected composition's private imports.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Overrides {
    pub agent: Option<String>,
    pub compute: Option<String>,
    pub harness: Option<String>,
    pub model: Option<String>,
    pub reasoning: Option<Reasoning>,
}

pub struct SessionContext<'a> {
    pub paths: &'a RunPaths<'a>,
    pub base: &'a str,
    pub actor: &'a str,
    pub terminal: &'a str,
    pub trk_bin: &'a Path,
    /// Explicit launch environment only; the compiler never reads process env.
    pub trk_env: &'a BTreeMap<String, String>,
    /// Shared discovery for the selected session plan, using caller-observed facts.
    pub gate_discovery: Option<GateDiscovery>,
}

pub struct CompileInput<'a> {
    /// The same show-shaped issue object used by check, preview and launch.
    pub issue: &'a Value,
    pub epics: &'a [Epic],
    /// Literal one-time launch text, appended before lowering any delivery format.
    pub note: Option<&'a str>,
    pub overrides: Overrides,
    pub session: SessionContext<'a>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ResourceSelection {
    pub reference: ResolvedReference,
    pub lineage: Vec<ResolvedReference>,
    /// Values are deliberately absent: even replaced secret settings retain origins.
    pub fields: BTreeMap<String, Vec<SourceLocation>>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Provenance {
    /// Active roots in precedence order, including settings-only overlays.
    pub manifests: Vec<BundleId>,
    pub composition: Option<Field<ResolvedReference>>,
    pub composition_lineage: Vec<ResolvedReference>,
    pub composition_fields: BTreeMap<String, Vec<SourceLocation>>,
    pub route: Vec<SourceLocation>,
    pub type_selection: Vec<SourceLocation>,
    pub default_type: Vec<SourceLocation>,
    pub compute_selection: Vec<SourceLocation>,
    pub default_type_without_repository: Vec<SourceLocation>,
    pub landing_binding: Vec<SourceLocation>,
    pub settings: BTreeMap<String, Vec<SettingOrigin>>,
    pub overrides: Overrides,
}

#[derive(Debug, Clone, Serialize)]
pub struct WorkspacePlan {
    pub kind: Workspace,
    pub deliverable: Deliverable,
    pub cwd: PathBuf,
    pub worktree: Option<PathBuf>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub configuration: Option<PathBuf>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AvailabilityKind {
    Harness,
    Launcher,
    Integration,
    LandingAuthentication,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Availability {
    Unresolved,
    Available,
    Unavailable,
}

#[derive(Debug, Clone, Serialize)]
pub struct AvailabilityCandidate {
    pub kind: AvailabilityKind,
    pub name: String,
    pub availability: Availability,
}

/// Ordered alternatives, not a launcher selected by running an availability probe.
#[derive(Debug, Clone)]
pub struct LauncherCandidate {
    pub name: String,
    pub profile: trk_core::config_v2::settings::LauncherProfile,
    pub origins: Vec<SettingOrigin>,
    pub availability: Availability,
}

/// Executable values are retained for actual launch. Serialization is an inspection
/// view: environment/header secrets and generated file contents are not disclosed.
#[derive(Debug)]
pub struct RunPlan {
    pub issue_type: String,
    pub repository: RepositoryPolicy,
    pub difficulty: Option<Difficulty>,
    pub issue: Value,
    pub type_resource: ResourceSelection,
    pub agent: ResourceSelection,
    pub workflow: ResourceSelection,
    pub landing: Option<ResourceSelection>,
    pub landing_kind: Option<Name>,
    pub compute: ResourceSelection,
    pub harness: ResourceSelection,
    pub model: Option<String>,
    pub reasoning: Option<Reasoning>,
    pub tools: ToolPolicy,
    pub integrations: BTreeMap<trk_core::config_v2::Name, Integration>,
    pub workspace: WorkspacePlan,
    pub base: Option<String>,
    pub gates: GateDiscovery,
    pub instructions: String,
    pub briefing: String,
    /// Ordered role, agent guidance, type guidance, workflow and landing fragments.
    pub fragments: Vec<RenderedFragment>,
    pub execution: LoweredHarness,
    pub availability: Vec<AvailabilityCandidate>,
    pub launchers: Vec<LauncherCandidate>,
    pub provenance: Provenance,
}

impl RunPlan {
    pub fn inspection(&self) -> Value {
        let mut secrets: Vec<&str> = Vec::new();
        for integration in self.integrations.values() {
            match integration {
                Integration::Stdio { env, .. } => secrets.extend(env.values().map(String::as_str)),
                Integration::Http { headers, .. } => {
                    secrets.extend(headers.values().map(String::as_str));
                }
            }
        }
        secrets.extend(self.execution.env.values().map(String::as_str));
        secrets.retain(|value| !value.is_empty());
        secrets.sort_unstable_by_key(|value| std::cmp::Reverse(value.len()));
        let patterns = secrets
            .into_iter()
            .map(|secret| serde_json::to_string(secret).map(|encoded| (secret, encoded)))
            .collect::<serde_json::Result<Vec<_>>>();
        let redact = |source: &str| {
            // Never expose a command or path if we cannot build every redaction pattern.
            let Ok(patterns) = &patterns else {
                return "[redacted]".to_owned();
            };
            let mut output = source.to_owned();
            for (secret, encoded) in patterns {
                let escaped = &encoded[1..encoded.len() - 1];
                if escaped != *secret && output.contains(escaped) {
                    output = output.replace(escaped, "[redacted]");
                }
                if output.contains(*secret) {
                    output = output.replace(*secret, "[redacted]");
                }
            }
            output
        };
        let integrations: BTreeMap<_, _> = self.integrations.iter().map(|(name, integration)| {
            let summary = match integration {
                Integration::Stdio { env, .. } => json!({"transport":"stdio", "environment_keys":env.keys().collect::<Vec<_>>()}),
                Integration::Http { headers, .. } => json!({"transport":"http", "header_names":headers.keys().collect::<Vec<_>>()}),
            };
            (name.as_str(), summary)
        }).collect();
        let mut plan = json!({
            "issue_type": self.issue_type, "difficulty": self.difficulty, "issue": self.issue,
            "type": self.type_resource, "agent": self.agent, "workflow": self.workflow,
            "repository": self.repository,
            "landing": self.landing, "landing_kind": self.landing_kind,
            "compute": self.compute, "harness": self.harness, "model": self.model,
            "reasoning": self.reasoning, "tools": self.tools, "integrations": integrations,
            "workspace": self.workspace, "instructions": self.instructions, "briefing": self.briefing,
            "base": self.base, "gates": self.gates,
            "fragments": self.fragments, "availability": self.availability, "provenance": self.provenance,
            "launchers": self.launchers.iter().map(|candidate| json!({
                "name": candidate.name, "origins": candidate.origins, "availability": candidate.availability,
            })).collect::<Vec<_>>(),
            "execution": {
                "argv": self.execution.argv.iter().map(|arg| redact(arg)).collect::<Vec<_>>(),
                "environment_keys": self.execution.env.keys().collect::<Vec<_>>(),
                "file_paths": self.execution.files.keys().map(|path| redact(path)).collect::<Vec<_>>(),
                "send_briefing": self.execution.send_briefing,
            },
        });
        // Retain one run-level snapshot, distinct from mutable issue details.
        if let Some(binding) = plan["issue"]
            .as_object_mut()
            .and_then(|issue| issue.remove("work_binding"))
        {
            plan["work_binding"] = binding;
            plan["fresh_verification_required"] = json!(true);
        }
        plan
    }
}

impl Serialize for RunPlan {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        self.inspection().serialize(serializer)
    }
}

pub struct Compiler<'g, 'p> {
    catalog: &'g Catalog,
    user: Option<&'g ImportGraph<'p>>,
    project: &'g ImportGraph<'p>,
}

macro_rules! selection {
    ($reference:expr, $resource:expr, $($field:ident),+ $(,)?) => {{
        let resource = &$resource;
        let mut fields = BTreeMap::new();
        $(if let Some(field) = &resource.$field {
            fields.insert(stringify!($field).into(), field.origins.clone());
        })+
        ResourceSelection { reference: $reference.clone(), lineage: resource.lineage.clone(), fields }
    }};
}

/// Stable resource/workspace selection, independent of actor, terminal and run identity.
/// Render this selection again only when those session facts become final.
pub struct RunSelection<'g> {
    issue_type: String,
    difficulty: Option<Difficulty>,
    active: &'g ActiveType,
    issue_type_def: &'g EffectiveIssueType,
    agent_ref: ResolvedReference,
    agent_def: EffectiveAgent,
    tools: ToolPolicy,
    integrations: BTreeMap<trk_core::config_v2::Name, Integration>,
    workflow_ref: &'g ResolvedReference,
    workflow: &'g EffectiveWorkflow,
    workspace_plan: WorkspacePlan,
    binding: Option<&'g Field<EffectiveLandingBinding>>,
    landing: Option<(&'g ResolvedReference, &'g EffectiveLanding)>,
    landing_kind: Option<&'g Name>,
    gates: GateDiscovery,
    compute_selection: Option<&'g Field<ResolvedReference>>,
    compute_ref: ResolvedReference,
    compute_def: EffectiveComputeProfile,
    harness_ref: ResolvedReference,
    harness_def: EffectiveHarness,
    model: Option<String>,
    reasoning: Option<Reasoning>,
    adapter: Harness,
}

struct RenderedPrompt {
    issue: Value,
    instructions: String,
    briefing: String,
    fragments: Vec<RenderedFragment>,
    context: Value,
}

fn graph_error(error: &GraphError) -> Error {
    Error::new(Code::ConfigInvalid, error.to_string())
}

/// Borrow a UTF-8 prefix without scanning or copying the omitted history.
fn briefing_prefix(text: &str, max_bytes: usize) -> &str {
    let mut end = text.len().min(max_bytes);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

fn append_adopted_work(briefing: &mut String, binding: &Value) {
    let _ = writeln!(
        briefing,
        "\n## Adopted work (binding revision {})\n\nWorkspace: {}\nSource repository: {}; branch: {}\nDestination repository: {}; base: {}\nHead observed at adoption: {}",
        binding["revision"],
        binding["worktree"],
        binding["source_repository"],
        binding["branch"],
        binding["destination_repository"],
        binding["base"],
        binding["observed_head"]
    );
    if let Some(target) = binding.get("target").filter(|target| !target.is_null()) {
        let _ = writeln!(
            briefing,
            "Bound target {}: {} (ID {}). Use this target only; do not create a duplicate or replacement.",
            target["label"], target["reference"], target["id"]
        );
    }
    briefing.push_str(
        "Fresh verification is required for this run and the revision being delivered. Historical notes, commits, CI and receipts are not fresh evidence. Adoption grants no claim, launch, push, review, merge, queue or deployment authority. Follow the selected workflow and landing policy.\n",
    );
}

fn append_briefing_history(briefing: &mut String, issue: &Value, epics: &[Epic]) {
    let assigned = issue["epic"].as_str();
    if let Some(name) = assigned {
        let _ = writeln!(briefing, "\nEpic: `{name}`");
        if let Some(epic) = epics.iter().find(|epic| epic.name == name) {
            let description = briefing_prefix(&epic.description, 1024);
            briefing.push_str("- ");
            briefing.push_str(name);
            for (index, word) in description.split_whitespace().enumerate() {
                briefing.push_str(if index == 0 { ": " } else { " " });
                briefing.push_str(word);
            }
            briefing.push('\n');
            let omitted = epic.description.len() - description.len();
            if omitted > 0 {
                let _ = writeln!(briefing, "Epic description: {omitted} bytes omitted.");
            }
        }
    }
    let omitted_epics = epics
        .iter()
        .filter(|epic| Some(epic.name.as_str()) != assigned)
        .count();
    let _ = writeln!(
        briefing,
        "\n{omitted_epics} other active epics omitted. Full epic catalog (including archived assigned epics): `trk epic list --all --json`."
    );
    if let Some(notes) = issue["notes"].as_array().filter(|notes| !notes.is_empty()) {
        let start = notes.len().saturating_sub(3);
        let _ = writeln!(
            briefing,
            "\n## Recent handoff\n\nLatest {} of {} notes, oldest first; {start} older notes omitted. Omitted history has not been reviewed.",
            notes.len() - start,
            notes.len()
        );
        for note in &notes[start..] {
            briefing.push('\n');
            for (key, limit, suffix) in [
                ("actor", 256, " ("),
                ("at", 64, "):\n"),
                ("body", 2048, "\n"),
            ] {
                let text = note[key].as_str().unwrap_or("");
                let prefix = briefing_prefix(text, limit);
                briefing.push_str(prefix);
                let omitted = text.len() - prefix.len();
                if omitted > 0 {
                    let _ = write!(briefing, " [truncated: {omitted} bytes omitted]");
                }
                briefing.push_str(suffix);
            }
        }
        let _ = writeln!(
            briefing,
            "\nFull notes, including omitted content: `trk show {} --with notes --json`.",
            issue["id"].as_str().unwrap_or("")
        );
    }
}

fn invalid(reference: &ResolvedReference, message: impl Into<String>) -> Error {
    graph_error(&GraphError {
        origin: Some(Box::new(reference.origin.clone())),
        import_chain: reference.import_chain.clone(),
        message: format!("{:?}: {}", reference.identity, message.into()),
    })
}

impl<'g, 'p> Compiler<'g, 'p> {
    #[must_use]
    pub fn new(
        catalog: &'g Catalog,
        user: Option<&'g ImportGraph<'p>>,
        project: &'g ImportGraph<'p>,
    ) -> Self {
        Self {
            catalog,
            user,
            project,
        }
    }

    fn graph(&self, bundle: &BundleId) -> Result<&'g ImportGraph<'p>> {
        if self.project.bundles().any(|(id, _)| id == bundle) {
            return Ok(self.project);
        }
        self.user.ok_or_else(|| {
            Error::new(
                Code::ConfigInvalid,
                format!("missing import graph for {bundle:?}"),
            )
        })
    }

    fn override_reference(
        &self,
        spelling: &str,
        kind: ResourceKind,
        flag: &str,
    ) -> Result<ResolvedReference> {
        // CLI overrides can name inherited resources too. A declared alias
        // owns its entire namespace; never retry a missing export elsewhere.
        let graph = self
            .user
            .filter(|_| !self.project.declares(kind, spelling))
            .unwrap_or(self.project);
        graph
            .resolve(&graph.root, kind, spelling, &[flag])
            .map_err(|error| graph_error(&error))
    }

    /// Select resources and render an executable plan for the supplied session.
    ///
    /// # Errors
    /// Propagates binding, workspace, prompt and adapter errors from
    /// [`Self::select`] and [`Self::render`].
    pub fn compile(&self, input: CompileInput<'_>) -> Result<RunPlan> {
        let selection = self.select(&input)?;
        self.render(&selection, input)
    }

    fn validate_paths(session: &SessionContext<'_>) -> Result<()> {
        let paths = session.paths;
        let repository = paths.repository.as_ref();
        for path in [
            paths.project_root.as_path(),
            &paths.session_dir,
            session.trk_bin,
        ]
        .into_iter()
        .chain(
            repository
                .into_iter()
                .flat_map(|repo| [repo.primary, repo.worktree.as_path(), repo.cwd.as_path()]),
        ) {
            if !path.is_absolute() {
                return Err(Error::new(
                    Code::ConfigInvalid,
                    format!(
                        "prospective session paths must be absolute: {}",
                        path.display()
                    ),
                ));
            }
        }
        Ok(())
    }

    fn workspace_plan(
        paths: &RunPaths<'_>,
        workflow_ref: &ResolvedReference,
        workflow: &EffectiveWorkflow,
    ) -> Result<WorkspacePlan> {
        let repository = paths.repository.as_ref();
        let workspace = workflow
            .workspace
            .as_ref()
            .ok_or_else(|| invalid(workflow_ref, "workflow requires a workspace"))?
            .value;
        let deliverable = workflow
            .deliverable
            .as_ref()
            .ok_or_else(|| invalid(workflow_ref, "workflow requires a deliverable"))?
            .value;
        let (cwd, worktree) = match (workspace, repository) {
            (Workspace::IssueWorktree, Some(repo)) => {
                (repo.cwd.clone(), Some(repo.worktree.clone()))
            }
            (
                Workspace::ProjectRoot
                | Workspace::RepositoryOrSession
                | Workspace::TrackerConfiguration,
                Some(repo),
            ) => (repo.primary.to_owned(), None),
            (Workspace::SessionDirectory, _)
            | (Workspace::RepositoryOrSession | Workspace::TrackerConfiguration, None) => {
                (paths.session_dir.clone(), None)
            }
            (Workspace::IssueWorktree | Workspace::ProjectRoot, None) => {
                return Err(invalid(workflow_ref, "workspace requires a repository"));
            }
        };
        let configuration = if matches!(workspace, Workspace::TrackerConfiguration) {
            Some(
                paths
                    .configuration
                    .as_ref()
                    .filter(|path| path.is_absolute())
                    .ok_or_else(|| {
                        invalid(
                            workflow_ref,
                            "tracker_configuration requires an explicit absolute manifest path",
                        )
                    })?
                    .clone(),
            )
        } else {
            None
        };
        Ok(WorkspacePlan {
            kind: workspace,
            deliverable,
            cwd,
            worktree,
            configuration,
        })
    }

    fn adapter(harness_def: &EffectiveHarness) -> Harness {
        Harness {
            command: harness_def
                .command
                .as_ref()
                .map(|field| field.value.clone()),
            args: harness_def.args.as_ref().map(|field| field.value.clone()),
            args_json: harness_def
                .args_json
                .as_ref()
                .map(|field| field.value.clone()),
            env: harness_def.env.as_ref().map(|field| field.value.clone()),
            files: harness_def.files.as_ref().map(|field| field.value.clone()),
            model_args: harness_def
                .model_args
                .as_ref()
                .map(|field| field.value.clone()),
            reasoning_args: harness_def
                .reasoning_args
                .as_ref()
                .map(|field| field.value.clone()),
            models: harness_def.models.as_ref().map(|field| field.value.clone()),
            tool_policy: harness_def
                .tool_policy
                .as_ref()
                .map(|field| field.value.clone()),
            integrations: harness_def
                .integrations
                .as_ref()
                .map(|field| field.value.clone()),
            briefing: harness_def.briefing.as_ref().map(|field| field.value),
            ..Harness::default()
        }
    }

    /// Resolve stable bindings without interpreting identity-dependent templates.
    ///
    /// # Errors
    /// Rejects invalid session paths, issue types or difficulty, missing or
    /// incompatible resources, invalid workspace choices and gate discovery failures.
    pub fn select(&self, input: &CompileInput<'_>) -> Result<RunSelection<'g>> {
        Self::validate_paths(&input.session)?;
        let paths = input.session.paths;
        let issue_type = input.issue["type"].as_str().ok_or_else(|| {
            Error::new(Code::ConfigInvalid, "issue.type must name an active type")
        })?;
        // One input snapshot drives selection, prompt context and retained provenance.
        // Missing/null stays absent; default compute never authors an estimate.
        let difficulty =
            Option::<Difficulty>::deserialize(&input.issue["difficulty"]).map_err(|error| {
                Error::new(
                    Code::ConfigInvalid,
                    format!("invalid issue.difficulty: {error}"),
                )
            })?;
        let (active, issue_type_def) = self
            .catalog
            .select_for_filing(Some(issue_type), paths.repository.is_some())
            .map_err(|error| graph_error(&error))?;
        let route = &active.route.value;
        let agent_ref = input
            .overrides
            .agent
            .as_deref()
            .map(|name| self.override_reference(name, ResourceKind::Agent, "--agent"))
            .transpose()?
            .unwrap_or_else(|| route.agent.clone());
        let agent = Resolver::new(self.graph(&agent_ref.identity.bundle)?)
            .agent(&agent_ref)
            .map_err(|error| graph_error(&error))?;
        let tools = agent
            .tools
            .as_ref()
            .ok_or_else(|| {
                invalid(
                    &agent_ref,
                    "agent requires a declared/inherited tool policy; no unrestricted fallback",
                )
            })?
            .value
            .clone();
        let integrations = agent
            .integrations
            .as_ref()
            .map(|field| field.value.clone())
            .unwrap_or_default();
        let workflow_ref = &route.workflow;
        let workflow = self
            .catalog
            .resources
            .workflows
            .get(&workflow_ref.identity)
            .ok_or_else(|| invalid(workflow_ref, "workflow not found in catalog"))?;
        let workspace_plan = Self::workspace_plan(paths, workflow_ref, workflow)?;
        let binding = self.catalog.bindings.get(&workflow_ref.identity);
        let landing = binding
            .map(|binding| {
                let reference = &binding.value.landing;
                let resource = self
                    .catalog
                    .resources
                    .landings
                    .get(&reference.identity)
                    .ok_or_else(|| invalid(reference, "landing not found in catalog"))?;
                Ok::<_, Error>((reference, resource))
            })
            .transpose()?;
        let landing_kind =
            landing.and_then(|(_, resource)| resource.kind.as_ref().map(|field| &field.value));
        let gates = match input.session.gate_discovery.clone() {
            Some(discovery) => discovery,
            None => gate_discovery::discover(
                self.catalog,
                input.issue["id"].as_str().unwrap_or_default(),
                workflow_ref,
                landing.map(|(reference, _)| reference),
                &GateWorkspace::default(),
            )
            .map_err(|error| graph_error(&error))?,
        };
        let compute_selection = match difficulty {
            Some(Difficulty::Small) => self.catalog.compute.small.as_ref(),
            Some(Difficulty::Standard) => self.catalog.compute.standard.as_ref(),
            Some(Difficulty::Hard) => self.catalog.compute.hard.as_ref(),
            None => None,
        }
        .or(self.catalog.compute.default.as_ref());
        let compute_ref = input
            .overrides
            .compute
            .as_deref()
            .map(|name| self.override_reference(name, ResourceKind::Compute, "compute override"))
            .transpose()?
            .or_else(|| compute_selection.map(|field| field.value.clone()))
            .ok_or_else(|| {
                Error::new(
                    Code::ConfigInvalid,
                    "no default compute selection; set [compute] default to a compute profile reference",
                )
            })?;
        let compute = Resolver::new(self.graph(&compute_ref.identity.bundle)?)
            .compute(&compute_ref)
            .map_err(|error| graph_error(&error))?;
        let harness_ref = input
            .overrides
            .harness
            .as_deref()
            .map(|name| self.override_reference(name, ResourceKind::Harness, "--harness"))
            .transpose()?
            .or_else(|| compute.harness.as_ref().map(|field| field.value.clone()))
            .ok_or_else(|| invalid(&compute_ref, "compute profile requires a harness"))?;
        let harness = Resolver::new(self.graph(&harness_ref.identity.bundle)?)
            .harness(&harness_ref)
            .map_err(|error| graph_error(&error))?;
        let model = input
            .overrides
            .model
            .clone()
            .or_else(|| compute.model.as_ref().map(|field| field.value.clone()));
        let reasoning = input
            .overrides
            .reasoning
            .or_else(|| compute.reasoning.as_ref().map(|field| field.value));
        let adapter = Self::adapter(&harness);
        Ok(RunSelection {
            issue_type: issue_type.into(),
            difficulty,
            active,
            issue_type_def,
            agent_ref,
            agent_def: agent,
            tools,
            integrations,
            workflow_ref,
            workflow,
            workspace_plan,
            binding,
            landing,
            landing_kind,
            gates,
            compute_selection,
            compute_ref,
            compute_def: compute,
            harness_ref,
            harness_def: harness,
            model,
            reasoning,
            adapter,
        })
    }

    fn render_prompt(
        &self,
        selection: &RunSelection<'g>,
        input: &CompileInput<'_>,
        gates: &GateDiscovery,
    ) -> Result<RenderedPrompt> {
        let RunSelection {
            issue_type,
            issue_type_def,
            agent_ref,
            agent_def,
            workflow_ref,
            workflow,
            workspace_plan,
            landing,
            landing_kind,
            harness_ref,
            ..
        } = selection;
        let workspace = workspace_plan.kind;
        let deliverable = workspace_plan.deliverable;
        let settings = &self.catalog.settings;
        let session = &input.session;
        let paths = session.paths;
        let repository = paths.repository.as_ref();
        let base = repository.map(|_| session.base);
        let project = repository.map(|repo| repo.primary);
        let verify = repository.and(settings.run.verify.as_deref());
        let landing_mode = landing.and_then(|(_, resource)| resource.mode());
        let mut context = prompt::rendering_context(
            input.issue,
            json!({
                "epics": input.epics,
                "project": { "name": project.and_then(|path| path.file_name()).map(|name| name.to_string_lossy()), "root": project },
                "type": { "name": issue_type, "description": issue_type_def.description.as_ref().map(|field| &field.value), "fields": issue_type_def.fields.as_ref().map(|field| &field.value), "repository": issue_type_def.repository_policy() },
                "agent": { "name": agent_ref.identity.name, "description": agent_def.description.as_ref().map(|field| &field.value) },
                "workflow": { "name": workflow_ref.identity.name, "workspace": workspace, "deliverable": deliverable, "configuration": workspace_plan.configuration },
                "landing": landing_kind,
                "config": { "queue": settings.queue, "wait": settings.wait, "claims": settings.claims, "run": { "base": base, "worktrees": repository.and(settings.run.worktrees.as_deref()), "verify": verify, "landing": landing_mode } },
                "worktree": workspace_plan.worktree, "cwd": workspace_plan.cwd,
                "session_dir": paths.session_dir, "base": base,
                "verify": repository.map(|_| verify.unwrap_or_default()),
                "actor": session.actor, "harness": harness_ref.identity.name,
                "fold_instructions": true, "instructions": null,
            }),
        )?;
        let issue = context
            .get_mut("issue")
            .filter(|issue| issue.is_object())
            .ok_or_else(|| Error::new(Code::ConfigInvalid, "prompt issue must be an object"))?;
        // Retain a stored association verbatim. Synthetic previews have no
        // stored issue, so describe only the checkout selected for the sample.
        match (input.issue.get("repository"), repository) {
            (None, _) => {
                issue["repository"] = project.map_or(
                    Value::Null,
                    |root| json!({"id": null, "primary_root": root}),
                );
            }
            (Some(Value::Null), None) => {}
            (Some(stored), Some(repo))
                if stored["primary_root"].as_str().map(Path::new) == Some(repo.primary) => {}
            _ => {
                return Err(Error::new(
                    Code::ConfigInvalid,
                    "issue repository does not match the selected checkout",
                ));
            }
        }
        let renderer = PlanRenderer::new(self.user, self.project);
        let mut fragments = Vec::new();
        let landing_guidance = landing.and_then(|(_, resource)| resource.guidance.as_ref());
        for guidance in [
            agent_def.instructions.as_ref(),
            agent_def.guidance.as_ref(),
            issue_type_def.guidance.as_ref(),
            workflow.guidance.as_ref(),
            landing_guidance,
        ]
        .into_iter()
        .flatten()
        {
            for reference in &guidance.value {
                fragments.extend(renderer.render(reference, &context)?);
            }
        }
        let instructions = fragments
            .iter()
            .map(|fragment| fragment.text.as_str())
            .collect::<Vec<_>>()
            .join("\n\n");
        let issue = context["issue"].take();
        let mut briefing = format!(
            "Work on {} \"{}\".\n\n{}\n",
            issue["id"].as_str().unwrap_or(""),
            issue["title"].as_str().unwrap_or(""),
            prompt::issue_text(&issue)
        );
        append_briefing_history(&mut briefing, &issue, input.epics);
        if let Some(binding) = issue.get("work_binding") {
            append_adopted_work(&mut briefing, binding);
        }
        if !instructions.is_empty() {
            briefing.push_str("\n## Instructions\n\n");
            briefing.push_str(&instructions);
        }
        if let Some(target) = &workspace_plan.configuration {
            let _ = write!(
                briefing,
                "\n\nTracker configuration scope: only the {} manifest {}. The working directory is not a grant to edit other files.",
                if repository.is_some() {
                    "repository"
                } else {
                    "user"
                },
                target.display()
            );
        }
        briefing.push_str("\n\n");
        briefing.push_str(&gates.briefing());
        if let Some(note) = input.note {
            briefing.push_str("\n\n## One-time prompt note\n\n");
            briefing.push_str(note);
        }
        prompt::append_tag_instructions(&mut briefing, &issue, &settings.tags)?;
        Ok(RenderedPrompt {
            issue,
            instructions,
            briefing,
            fragments,
            context,
        })
    }

    fn lower_harness(
        selection: &RunSelection<'g>,
        input: &CompileInput<'_>,
        prompt: &mut RenderedPrompt,
    ) -> Result<LoweredHarness> {
        let RunSelection {
            agent_ref,
            agent_def,
            harness_ref,
            adapter,
            tools,
            integrations,
            model,
            reasoning,
            ..
        } = selection;
        let session = &input.session;
        let paths = session.paths;
        let RenderedPrompt {
            issue,
            instructions,
            briefing,
            context,
            ..
        } = prompt;
        let object = context
            .as_object_mut()
            .ok_or_else(|| Error::new(Code::ConfigInvalid, "prompt variables must be an object"))?;
        object.insert("agent".into(), json!(agent_ref.identity.name));
        object.insert("issue".into(), json!(issue["id"]));
        object.insert("name".into(), json!(session.terminal));
        object.insert("briefing".into(), json!(briefing));
        object.insert("instructions".into(), json!(instructions));
        object.insert(
            "briefing_file".into(),
            json!(paths.session_dir.join("briefing.md")),
        );
        object.insert(
            "instructions_file".into(),
            json!(paths.session_dir.join("instructions.md")),
        );
        object.insert(
            "mcp_json_file".into(),
            json!(paths.session_dir.join("mcp.json")),
        );
        object.insert("trk_command".into(), json!(session.trk_bin));
        // Bind the same identity before rendering any argv, environment or
        // helper file. A resumed session follows its live run, not a fixed lease.
        if !session
            .trk_env
            .get("TRK_HOME")
            .is_some_and(|home| Path::new(home).is_absolute())
        {
            return Err(Error::new(
                Code::ConfigInvalid,
                "a managed session requires an absolute TRK_HOME",
            ));
        }
        let mut trk_env: serde_json::Map<_, _> = session
            .trk_env
            .iter()
            .map(|(name, value)| (name.clone(), Value::String(value.clone())))
            .collect();
        trk_env.remove("TRK_AUTHORITY_GENERATION");
        trk_env.insert("TRK_ACTOR".into(), json!(session.actor));
        trk_env.insert("TRK_ISSUE".into(), json!(issue["id"]));
        trk_env.insert("TRK_AGENT".into(), json!(agent_ref.identity.name));
        object.insert("trk_env".into(), Value::Object(trk_env));
        let mut execution = plan_harness::lower(LowerInput {
            adapter,
            tools,
            integrations,
            model: model.as_deref(),
            reasoning: *reasoning,
            context,
        })
        .map_err(|error| {
            invalid(
                harness_ref,
                format!("final binding (including explicit overrides): {error}"),
            )
            .with_detail(
                "tool_policy_origins",
                json!(agent_def.tools.as_ref().map(|field| &field.origins)),
            )
            .with_detail("overrides", json!(input.overrides))
        })?;
        let cli_dir = session.trk_bin.parent().ok_or_else(|| {
            Error::new(
                Code::ConfigInvalid,
                "trk binary requires a parent directory",
            )
        })?;
        let inherited_path = execution.env.get("PATH").map_or("", String::as_str);
        let paths =
            std::iter::once(cli_dir.to_path_buf()).chain(std::env::split_paths(inherited_path));
        let path = std::env::join_paths(paths).map_err(|error| {
            Error::new(Code::ConfigInvalid, format!("cannot set CLI PATH: {error}"))
        })?;
        execution
            .env
            .insert("PATH".into(), path.to_string_lossy().into_owned());
        Ok(execution)
    }

    fn candidates(
        &self,
        selection: &RunSelection<'g>,
    ) -> Result<(Vec<AvailabilityCandidate>, Vec<LauncherCandidate>)> {
        let RunSelection {
            harness_ref,
            integrations,
            landing,
            ..
        } = selection;
        let settings = &self.catalog.settings;
        let mut availability = vec![AvailabilityCandidate {
            kind: AvailabilityKind::Harness,
            name: harness_ref.identity.name.clone(),
            availability: Availability::Unresolved,
        }];
        let mut launchers = Vec::new();
        for name in settings.launcher.use_profiles.iter().flatten() {
            let profile = settings.launcher.profiles.get(name).ok_or_else(|| {
                Error::new(
                    Code::ConfigInvalid,
                    format!(
                        "launcher.use references undefined profile {}",
                        name.as_str()
                    ),
                )
            })?;
            let key = vec!["launcher".into(), "profiles".into(), name.as_str().into()];
            launchers.push(LauncherCandidate {
                name: name.as_str().into(),
                profile: profile.clone(),
                origins: settings.provenance.get(&key).cloned().unwrap_or_default(),
                availability: Availability::Unresolved,
            });
            availability.push(AvailabilityCandidate {
                kind: AvailabilityKind::Launcher,
                name: name.as_str().into(),
                availability: Availability::Unresolved,
            });
        }
        availability.extend(integrations.keys().map(|name| AvailabilityCandidate {
            kind: AvailabilityKind::Integration,
            name: name.as_str().into(),
            availability: Availability::Unresolved,
        }));
        if let Some(authentication) =
            landing.and_then(|(_, resource)| resource.setup.as_ref()?.value.authentication.as_ref())
        {
            availability.push(AvailabilityCandidate {
                kind: AvailabilityKind::LandingAuthentication,
                name: authentication.as_str().into(),
                availability: Availability::Unresolved,
            });
        }
        Ok((availability, launchers))
    }

    /// Lower only the selected resources with the supplied session identity.
    ///
    /// # Errors
    /// Returns an error if the issue and checkout disagree, prompts or harness
    /// templates fail to render, or the launch environment or profiles are invalid.
    pub fn render(&self, selection: &RunSelection<'g>, input: CompileInput<'_>) -> Result<RunPlan> {
        let RunSelection {
            issue_type,
            difficulty,
            active,
            issue_type_def,
            agent_ref,
            agent_def,
            tools,
            integrations,
            workflow_ref,
            workflow,
            workspace_plan,
            binding,
            landing,
            landing_kind,
            gates,
            compute_selection,
            compute_ref,
            compute_def,
            harness_ref,
            harness_def,
            model,
            reasoning,
            ..
        } = selection;
        let gates = input.session.gate_discovery.as_ref().unwrap_or(gates);
        let settings = &self.catalog.settings;
        let base = input
            .session
            .paths
            .repository
            .as_ref()
            .map(|_| input.session.base);
        let mut prompt = self.render_prompt(selection, &input, gates)?;
        let execution = Self::lower_harness(selection, &input, &mut prompt)?;
        let (availability, launchers) = self.candidates(selection)?;
        let RenderedPrompt {
            issue,
            instructions,
            briefing,
            fragments,
            ..
        } = prompt;
        Ok(RunPlan {
            issue_type: issue_type.clone(),
            repository: issue_type_def.repository_policy(),
            difficulty: *difficulty,
            issue,
            type_resource: selection!(
                &active.selection.value,
                issue_type_def,
                description,
                repository,
                fields,
                guidance
            ),
            agent: selection!(
                agent_ref,
                agent_def,
                description,
                instructions,
                guidance,
                tools,
                integrations
            ),
            workflow: selection!(
                *workflow_ref,
                workflow,
                description,
                workspace,
                deliverable,
                guidance,
                gates
            ),
            landing: landing.map(|(reference, resource)| {
                selection!(
                    reference,
                    resource,
                    description,
                    kind,
                    setup,
                    guidance,
                    gate
                )
            }),
            landing_kind: landing_kind.cloned(),
            compute: selection!(
                compute_ref,
                compute_def,
                description,
                harness,
                model,
                reasoning
            ),
            harness: selection!(
                harness_ref,
                harness_def,
                description,
                command,
                args,
                args_json,
                env,
                files,
                model_args,
                reasoning_args,
                models,
                tool_policy,
                integrations,
                briefing
            ),
            model: model.clone(),
            reasoning: *reasoning,
            tools: tools.clone(),
            integrations: integrations.clone(),
            workspace: workspace_plan.clone(),
            base: base.map(str::to_owned),
            gates: gates.clone(),
            instructions,
            briefing,
            fragments,
            execution,
            availability,
            launchers,
            provenance: Provenance {
                manifests: self
                    .user
                    .into_iter()
                    .chain([self.project])
                    .map(|graph| graph.root.clone())
                    .collect(),
                composition: self.catalog.composition.clone(),
                composition_lineage: self.catalog.composition_lineage.clone(),
                composition_fields: self
                    .catalog
                    .composition_fields
                    .iter()
                    .map(|(name, origins)| ((*name).into(), origins.clone()))
                    .collect(),
                route: active.route.origins.clone(),
                type_selection: active.selection.origins.clone(),
                default_type: self
                    .catalog
                    .default_type
                    .as_ref()
                    .map(|field| field.origins.clone())
                    .unwrap_or_default(),
                default_type_without_repository: self
                    .catalog
                    .default_for(false)
                    .map(|field| field.origins.clone())
                    .unwrap_or_default(),
                compute_selection: compute_selection
                    .map(|field| field.origins.clone())
                    .unwrap_or_default(),
                landing_binding: binding
                    .map(|field| field.origins.clone())
                    .unwrap_or_default(),
                settings: settings
                    .provenance
                    .iter()
                    .map(|(field, origins)| (field.join("."), origins.clone()))
                    .collect(),
                overrides: input.overrides,
            },
        })
    }
}
