//! Active schema-2 catalog. Definitions are not discovery or activation inputs.
//!
//! Select project `use`, otherwise user `use`. Apply root user then project
//! overrides in their own namespaces; never combine composition catalogs by name.

use std::collections::BTreeMap;

use super::effective::{
    self, EffectiveAgent, EffectiveComputeProfile, EffectiveComputeSelection, EffectiveGate,
    EffectiveHarness, EffectiveIssueType, EffectiveLanding, EffectiveLandingBinding,
    EffectivePrompt, EffectiveRoute, EffectiveWorkflow, Field, Resolver,
};
use super::effective_settings::{EffectiveSettings, resolve_settings};
use super::gate_execution::{GateExecutionBinding, GateExecutorProfile, ResolvedGateExecution};
use super::graph::{
    GraphError, ImportGraph, ResolvedReference, ResourceId, ResourceKind, SourceLocation,
};
use super::resources::BundleId;
use super::{ComputeSelection, Deliverable, Name, Workspace};

/// A selectable name and its complete route. The type remains independent of
/// subsequent launch-time agent/compute overrides.
#[derive(Debug, Clone)]
pub struct ActiveType {
    pub selection: Field<ResolvedReference>,
    pub route: Field<EffectiveRoute>,
}

/// Only resources reachable from active selections. Keys are defining identities,
/// never flattened public aliases or resource filenames.
#[derive(Debug, Default)]
pub struct CatalogResources {
    pub types: BTreeMap<ResourceId, EffectiveIssueType>,
    pub agents: BTreeMap<ResourceId, EffectiveAgent>,
    pub workflows: BTreeMap<ResourceId, EffectiveWorkflow>,
    pub landings: BTreeMap<ResourceId, EffectiveLanding>,
    pub compute: BTreeMap<ResourceId, EffectiveComputeProfile>,
    pub harnesses: BTreeMap<ResourceId, EffectiveHarness>,
    pub prompts: BTreeMap<ResourceId, EffectivePrompt>,
    pub gates: BTreeMap<ResourceId, EffectiveGate>,
}

#[derive(Debug)]
pub struct Catalog {
    pub composition: Option<Field<ResolvedReference>>,
    pub composition_lineage: Vec<ResolvedReference>,
    /// Whole-field composition replacements, separate from named root overrides.
    pub composition_fields: BTreeMap<&'static str, Vec<SourceLocation>>,
    pub types: BTreeMap<String, ActiveType>,
    pub default_type: Option<Field<String>>,
    pub default_type_without_repository: Option<Field<String>>,
    pub compute: EffectiveComputeSelection,
    pub bindings: BTreeMap<ResourceId, Field<EffectiveLandingBinding>>,
    pub settings: EffectiveSettings,
    pub resources: CatalogResources,
    /// Public spellings in the selected user/project namespaces, not activation.
    pub gate_references: BTreeMap<String, ResolvedReference>,
    /// Grants and executor profiles come exclusively from the project root.
    pub gate_execution: BTreeMap<ResourceId, ResolvedGateExecution>,
    pub gate_executors: BTreeMap<Name, Field<GateExecutorProfile>>,
}

impl Catalog {
    /// No implicit imports, filesystem discovery, legacy fallback or launch.
    ///
    /// # Errors
    /// Rejects user-only project settings and invalid resource selections or bindings.
    pub fn resolve(
        user: Option<&ImportGraph<'_>>,
        project: &ImportGraph<'_>,
    ) -> Result<Self, GraphError> {
        if user.is_some() && project.manifest(&project.root).capacity.slots.is_some() {
            return Err(error(
                Some(project.location(&project.root, &["capacity", "slots"])),
                "capacity is user-only; configure it in TRK_HOME/config.toml",
            ));
        }
        let queue = &project.manifest(&project.root).queue;
        if user.is_some() && (queue.concurrency.is_some() || !queue.pools.is_empty()) {
            let origin = if let Some(pool) = queue.pools.keys().next() {
                project.location(&project.root, &["queue", "pools", pool.as_str()])
            } else {
                project.location(&project.root, &["queue", "concurrency"])
            };
            return Err(error(
                Some(origin),
                "queue is user-only; configure it in TRK_HOME/config.toml",
            ));
        }
        let mut builder = Builder::new(user, project);
        builder.activate(user, project)?;
        Ok(builder.catalog)
    }

    /// A checkout is trusted to supply execution policy for its own issues,
    /// not to change installation identity, storage or supervisor policy.
    /// Imported manifests never contribute ordinary settings.
    ///
    /// # Errors
    /// Rejects installation settings in the repository and invalid catalog selections.
    pub fn for_repository(
        user: &ImportGraph<'_>,
        repository: &ImportGraph<'_>,
    ) -> Result<Self, GraphError> {
        let root = &repository.root;
        let manifest = repository.manifest(root);
        let queue = &manifest.queue;
        for (key, present) in [
            ("user", manifest.user.email.is_some()),
            ("claims", manifest.claims.agent_lease.is_some()),
            ("wait", manifest.wait.chat_resume.is_some()),
            (
                "queue",
                queue.interval.is_some()
                    || queue.timeout.is_some()
                    || queue.max_wakes.is_some()
                    || queue.start_if_gone.is_some()
                    || queue.gc.is_some()
                    || queue.gc_grace.is_some(),
            ),
            (
                "skill",
                manifest.skill.path.is_some() || manifest.skill.links.is_some(),
            ),
            ("run.worktrees", manifest.run.worktrees.is_some()),
        ] {
            if present {
                return Err(error(
                    Some(repository.location(root, &key.split('.').collect::<Vec<_>>())),
                    format!("{key} is user-only; configure it in TRK_HOME/config.toml"),
                ));
            }
        }
        Self::resolve(Some(user), repository)
    }

    ///
    /// # Errors
    /// Rejects unauthorized workflows, missing origins and invalid executor profiles.
    pub fn gate_execution_binding(
        &self,
        gate: &ResourceId,
        workflow: &ResourceId,
    ) -> Result<GateExecutionBinding, String> {
        let policy = self.gate_execution.get(gate).ok_or(
            "script submission requires an explicit project gate_execution authorization for an isolated operator executor",
        )?;
        if !policy.enabled {
            return Err("project script execution authorization is disabled".into());
        }
        if !policy.workflows.contains(workflow) {
            return Err("project script execution authorization does not include the selected defining workflow".into());
        }
        let profile = self
            .gate_executors
            .get(&policy.context)
            .ok_or("script submission requires an explicitly provisioned project operator executor profile")?;
        profile.value.validate()?;
        Ok(GateExecutionBinding {
            context: policy.context.as_str().into(),
            workflow: workflow.clone(),
            profile: profile.value.clone(),
            origin: profile
                .origins
                .last()
                .ok_or("project executor profile has no origin")?
                .clone(),
        })
    }

    /// Fallback is by policy, never by route, name or catalog iteration order.
    #[must_use]
    pub fn default_for(&self, has_repository: bool) -> Option<&Field<String>> {
        if has_repository {
            return self.default_type.as_ref();
        }
        self.default_type_without_repository.as_ref().or_else(|| {
            self.default_type.as_ref().filter(|field| {
                let active = &self.types[&field.value];
                self.resources.types[&active.selection.value.identity]
                    .repository_policy()
                    .allows(false)
            })
        })
    }

    /// Unlike introspection, filing and execution require a compatible context.
    ///
    /// # Errors
    /// Rejects unavailable types or types incompatible with the repository context.
    pub fn select_for_filing(
        &self,
        name: Option<&str>,
        has_repository: bool,
    ) -> Result<(&ActiveType, &EffectiveIssueType), GraphError> {
        let name = name
            .or_else(|| self.default_for(has_repository).map(|f| f.value.as_str()))
            .ok_or_else(|| error(None, "no default type for this context; specify --type"))?;
        let (active, definition) = self.select_type(Some(name))?;
        if let Some(reason) = definition.repository_policy().rejection(has_repository) {
            return Err(error(
                definition
                    .repository
                    .as_ref()
                    .and_then(|f| f.origins.last())
                    .or_else(|| active.selection.origins.last())
                    .cloned(),
                format!("type '{name}' {reason}"),
            ));
        }
        Ok((active, definition))
    }

    /// Explicit and default selection share exactly the same required-field list.
    /// There is no fallback to another type when a name/default disappears.
    ///
    /// # Errors
    /// Reports a missing default or a type that is not active.
    pub fn select_type(
        &self,
        name: Option<&str>,
    ) -> Result<(&ActiveType, &EffectiveIssueType), GraphError> {
        let default_origin = if name.is_none() {
            self.default_type
                .as_ref()
                .and_then(|field| field.origins.last())
                .cloned()
        } else {
            None
        };
        let name = name
            .or_else(|| self.default_type.as_ref().map(|field| field.value.as_str()))
            .ok_or_else(|| {
                error(
                    None,
                    "no default type selected; specify an active catalog type",
                )
            })?;
        let active = self.types.get(name).ok_or_else(|| {
            error(
                default_origin,
                format!(
                    "inactive or unknown type {name:?}; active types: {}",
                    self.types.keys().cloned().collect::<Vec<_>>().join(", ")
                ),
            )
        })?;
        Ok((
            active,
            &self.resources.types[&active.selection.value.identity],
        ))
    }
}

fn error(origin: Option<SourceLocation>, message: impl Into<String>) -> GraphError {
    GraphError {
        origin: origin.map(Box::new),
        import_chain: vec![],
        message: message.into(),
    }
}

fn replace<T>(slot: &mut Option<Field<T>>, value: T, origin: SourceLocation) {
    *slot = Some(replacement(slot.take(), value, origin));
}

fn replacement<T>(previous: Option<Field<T>>, value: T, origin: SourceLocation) -> Field<T> {
    let mut origins = previous.map_or_else(Vec::new, |old| old.origins);
    origins.push(origin);
    Field { value, origins }
}

struct Builder<'g, 'p> {
    graphs: BTreeMap<BundleId, &'g ImportGraph<'p>>,
    catalog: Catalog,
}

impl<'g, 'p> Builder<'g, 'p> {
    fn new(user: Option<&'g ImportGraph<'p>>, project: &'g ImportGraph<'p>) -> Self {
        let mut graphs = BTreeMap::new();
        for graph in user.into_iter().chain(std::iter::once(project)) {
            for (id, _) in graph.bundles() {
                graphs.insert(id.clone(), graph);
            }
        }
        Self {
            graphs,
            catalog: Catalog {
                composition: None,
                types: BTreeMap::new(),
                default_type: None,
                default_type_without_repository: None,
                composition_lineage: Vec::new(),
                composition_fields: BTreeMap::new(),
                compute: EffectiveComputeSelection::default(),
                bindings: BTreeMap::new(),
                settings: resolve_settings(user, project),
                resources: CatalogResources::default(),
                gate_references: BTreeMap::new(),
                gate_execution: BTreeMap::new(),
                gate_executors: project
                    .manifest(&project.root)
                    .gate_executors
                    .iter()
                    .map(|(name, profile)| {
                        (
                            name.clone(),
                            Field {
                                value: profile.clone(),
                                origins: vec![
                                    project.location(
                                        &project.root,
                                        &["gate_executors", name.as_str()],
                                    ),
                                ],
                            },
                        )
                    })
                    .collect(),
            },
        }
    }

    fn resolve_gate_policy(
        &mut self,
        user: Option<&'g ImportGraph<'p>>,
        project: &'g ImportGraph<'p>,
    ) -> Result<(), GraphError> {
        for graph in user.into_iter().chain(std::iter::once(project)) {
            let manifest = graph.manifest(&graph.root);
            let mut spellings: Vec<String> = manifest
                .gates
                .keys()
                .map(|name| format!("gates.{}", name.as_str()))
                .collect();
            for import in graph.imports(&graph.root) {
                for name in graph.manifest(&import.target).exports.gates.keys() {
                    spellings.push(format!("{}.gates.{}", import.alias, name.as_str()));
                }
            }
            for spelling in spellings {
                let resolved = graph.resolve(&graph.root, ResourceKind::Gate, &spelling, &[])?;
                self.catalog.gate_references.insert(spelling, resolved);
            }
        }
        for (reference, policy) in &project.manifest(&project.root).gate_execution {
            let field = ["gate_execution", reference.as_str()];
            let gate = project.resolve(
                &project.root,
                ResourceKind::Gate,
                reference.as_str(),
                &field,
            )?;
            let mut workflows = std::collections::BTreeSet::new();
            for reference in &policy.workflows {
                let workflow = project.resolve(
                    &project.root,
                    ResourceKind::Workflow,
                    reference.as_str(),
                    &field,
                )?;
                if !workflows.insert(workflow.identity) {
                    return Err(error(
                        Some(project.location(&project.root, &field)),
                        "gate_execution workflows must have unique defining identities",
                    ));
                }
            }
            let resolved = ResolvedGateExecution {
                enabled: policy.enabled,
                workflows,
                context: policy.context.clone(),
                origin: project.location(&project.root, &field),
            };
            if self
                .catalog
                .gate_execution
                .insert(gate.identity, resolved)
                .is_some()
            {
                return Err(error(
                    Some(project.location(&project.root, &field)),
                    "gate_execution entries must have unique defining gate identities",
                ));
            }
        }
        Ok(())
    }

    fn activate(
        &mut self,
        user: Option<&'g ImportGraph<'p>>,
        project: &'g ImportGraph<'p>,
    ) -> Result<(), GraphError> {
        self.resolve_gate_policy(user, project)?;
        let mut types: BTreeMap<String, Field<ResolvedReference>> = BTreeMap::new();
        let mut routes: BTreeMap<String, Field<EffectiveRoute>> = BTreeMap::new();
        // Retain both use declarations when project explicitly replaces user use.
        let mut selection = None;
        for graph in user.into_iter().chain(std::iter::once(project)) {
            if let Some(reference) = &graph.manifest(&graph.root).use_composition {
                let resolved = graph.resolve(
                    &graph.root,
                    ResourceKind::Composition,
                    reference.as_str(),
                    &["use"],
                )?;
                let origin = resolved.origin.clone();
                replace(&mut selection, resolved, origin);
            }
        }
        if let Some(selected) = &selection {
            let graph = self.graphs[&selected.value.identity.bundle];
            let composition = Resolver::new(graph).composition(&selected.value)?;
            self.catalog.composition_lineage = composition.lineage;
            if let Some(field) = composition.description {
                self.catalog
                    .composition_fields
                    .insert("description", field.origins);
            }
            if let Some(field) = composition.types {
                self.catalog
                    .composition_fields
                    .insert("types", field.origins);
                for (name, reference) in field.value {
                    types.insert(
                        name.as_str().into(),
                        Field {
                            origins: vec![reference.origin.clone()],
                            value: reference,
                        },
                    );
                }
            }
            if let Some(field) = composition.routes {
                self.catalog
                    .composition_fields
                    .insert("routes", field.origins);
                for (name, route) in field.value {
                    self.apply_route(name.as_str(), route, &mut types, &mut routes)?;
                }
            }
            if let Some(field) = composition.bindings {
                self.catalog
                    .composition_fields
                    .insert("bindings", field.origins);
                for (workflow, binding) in field.value {
                    self.apply_binding(workflow, binding);
                }
            }
            if let Some(field) = composition.compute {
                self.catalog
                    .composition_fields
                    .insert("compute", field.origins);
                self.catalog.compute = field.value;
            }
            for (slot, field) in [
                (&mut self.catalog.default_type, composition.default_type),
                (
                    &mut self.catalog.default_type_without_repository,
                    composition.default_type_without_repository,
                ),
            ] {
                *slot = field.map(|field| Field {
                    value: field.value.as_str().into(),
                    origins: field.origins,
                });
            }
        }
        self.catalog.composition = selection;

        for graph in user.into_iter().chain(std::iter::once(project)) {
            let root = &graph.root;
            let manifest = graph.manifest(root);
            for (name, route) in &manifest.routes {
                let route =
                    effective::resolve_route(graph, root, route, &["routes", name.as_str()])?;
                self.apply_route(name.as_str(), route, &mut types, &mut routes)?;
            }
            for (workflow, binding) in
                effective::resolve_bindings(graph, root, &manifest.bindings, &["bindings"])?
            {
                self.apply_binding(workflow, binding);
            }
            let compute = effective::resolve_compute_selection(
                graph,
                root,
                &ComputeSelection {
                    default: manifest.compute.default.clone(),
                    by_difficulty: manifest.compute.by_difficulty.clone(),
                },
                &["compute"],
            )?;
            overlay_compute(&mut self.catalog.compute, compute);
            for (key, slot, name) in [
                (
                    "default_type",
                    &mut self.catalog.default_type,
                    &manifest.issues.default_type,
                ),
                (
                    "default_type_without_repository",
                    &mut self.catalog.default_type_without_repository,
                    &manifest.issues.default_type_without_repository,
                ),
            ] {
                if let Some(name) = name {
                    replace(
                        slot,
                        name.as_str().into(),
                        graph.location(root, &["issues", key]),
                    );
                }
            }
        }

        self.load_selections(types, routes)
    }

    fn load_selections(
        &mut self,
        types: BTreeMap<String, Field<ResolvedReference>>,
        mut routes: BTreeMap<String, Field<EffectiveRoute>>,
    ) -> Result<(), GraphError> {
        for (name, selection) in types {
            let route = routes.remove(&name).ok_or_else(|| {
                error(
                    selection.origins.last().cloned(),
                    format!("active type {name:?} requires an explicit agent/workflow route"),
                )
            })?;
            self.load_type(&selection.value)?;
            self.load_agent(&route.value.agent)?;
            self.load_workflow(&route.value.workflow)?;
            self.catalog
                .types
                .insert(name, ActiveType { selection, route });
        }
        for (default, has_repository) in [
            (&self.catalog.default_type, true),
            (&self.catalog.default_type_without_repository, false),
        ] {
            let Some(default) = default else { continue };
            let Some(active) = self.catalog.types.get(&default.value) else {
                return Err(error(
                    default.origins.last().cloned(),
                    format!("default type {:?} is not active", default.value),
                ));
            };
            let policy =
                self.catalog.resources.types[&active.selection.value.identity].repository_policy();
            if !policy.allows(has_repository) {
                let context = if has_repository { "with" } else { "without" };
                return Err(error(
                    default.origins.last().cloned(),
                    format!(
                        "default type {:?} cannot be filed {context} a repository (repository = {})",
                        default.value,
                        policy.as_str()
                    ),
                ));
            }
        }
        let compute = &self.catalog.compute;
        let selected: Vec<_> = [
            &compute.default,
            &compute.small,
            &compute.standard,
            &compute.hard,
        ]
        .into_iter()
        .filter_map(|field| field.as_ref().map(|field| field.value.clone()))
        .collect();
        for reference in selected {
            self.load_compute(&reference)?;
        }
        let bindings: Vec<_> = self
            .catalog
            .bindings
            .values()
            .map(|field| field.value.clone())
            .collect();
        for binding in bindings {
            self.load_workflow(&binding.workflow)?;
            self.load_landing(&binding.landing)?;
            let workflow = &self.catalog.resources.workflows[&binding.workflow.identity];
            if !matches!(
                workflow.deliverable.as_ref().map(|field| &field.value),
                Some(Deliverable::Branch)
            ) || !matches!(
                workflow.workspace.as_ref().map(|field| &field.value),
                Some(Workspace::IssueWorktree)
            ) {
                return Err(error(
                    Some(binding.landing.origin.clone()),
                    "branch landing requires an issue_worktree workflow with a branch deliverable",
                ));
            }
            if let Some(gate) = self.catalog.resources.landings[&binding.landing.identity]
                .gate
                .as_ref()
            {
                let definition = &self.catalog.resources.gates[&gate.value.identity];
                if !matches!(
                    definition.purpose.as_ref().map(|field| &field.value),
                    Some(super::gates::GatePurpose::Completion)
                ) {
                    return Err(error(
                        Some(gate.value.origin.clone()),
                        "landing gate must have completion purpose",
                    ));
                }
                if definition.receipt.is_none() {
                    return Err(error(
                        Some(gate.value.origin.clone()),
                        "landing completion gate requires a receipt contract",
                    ));
                }
            }
        }
        self.validate_routes()
    }

    fn validate_routes(&self) -> Result<(), GraphError> {
        for (name, active) in &self.catalog.types {
            let reference = &active.route.value.workflow;
            let workflow = &self.catalog.resources.workflows[&reference.identity];
            let policy =
                self.catalog.resources.types[&active.selection.value.identity].repository_policy();
            let workspace = workflow.workspace.as_ref().ok_or_else(|| {
                error(
                    Some(reference.origin.clone()),
                    "workflow must declare a workspace",
                )
            })?;
            if policy.allows(false)
                && matches!(
                    workspace.value,
                    Workspace::IssueWorktree | Workspace::ProjectRoot
                )
            {
                return Err(error(
                    workspace.origins.last().cloned(),
                    format!(
                        "type {name:?} (repository = {}) permits filing without a repository, but workspace {} requires one",
                        policy.as_str(),
                        serde_json::to_string(&workspace.value)
                            .map_err(|e| error(workspace.origins.last().cloned(), e.to_string()))?
                    ),
                ));
            }
            if matches!(
                workflow.deliverable.as_ref().map(|field| &field.value),
                Some(Deliverable::Branch)
            ) && !self.catalog.bindings.contains_key(&reference.identity)
            {
                return Err(error(
                    Some(reference.origin.clone()),
                    "branch workflow requires an explicit landing binding",
                ));
            }
            if self.catalog.compute.default.is_none() {
                return Err(error(
                    Some(active.route.value.origin.clone()),
                    format!(
                        "no default compute selection for type {name:?}; set [compute] default to a compute profile reference"
                    ),
                ));
            }
            let agent = &self.catalog.resources.agents[&active.route.value.agent.identity];
            let mode = agent
                .tools
                .as_ref()
                .ok_or_else(|| {
                    error(
                        Some(active.route.value.agent.origin.clone()),
                        "agent must declare a tool policy",
                    )
                })?
                .value
                .mode();
            for harness in self.catalog.resources.harnesses.values() {
                let transports = agent
                    .integrations
                    .iter()
                    .flat_map(|field| field.value.values().map(super::Integration::transport));
                validate_execution(
                    harness.tool_policy.as_ref().map(|f| &f.value),
                    harness.integrations.as_ref().map(|f| f.value.as_slice()),
                    mode,
                    transports,
                )
                .map_err(|message| {
                    error(
                        harness.lineage.last().map(|r| r.origin.clone()),
                        format!("type {name:?}: {message}"),
                    )
                })?;
            }
        }
        Ok(())
    }

    fn apply_route(
        &self,
        name: &str,
        route: EffectiveRoute,
        types: &mut BTreeMap<String, Field<ResolvedReference>>,
        routes: &mut BTreeMap<String, Field<EffectiveRoute>>,
    ) -> Result<(), GraphError> {
        // An implicit route preserves the selected type and records no invented
        // type replacement. Its complete binding has separate provenance.
        if let Some(reference) = &route.issue_type {
            let previous = types.remove(name);
            let updated = replacement(previous, reference.clone(), reference.origin.clone());
            types.insert(name.into(), updated);
        } else if !types.contains_key(name) {
            let graph = self.graphs[&route.origin.bundle];
            let reference = graph.resolve(
                &route.origin.bundle,
                ResourceKind::Type,
                &format!("types.{name}"),
                &["routes", name, "type"],
            )?;
            types.insert(
                name.into(),
                Field {
                    origins: vec![reference.origin.clone()],
                    value: reference,
                },
            );
        }
        let previous = routes.remove(name);
        let origin = route.origin.clone();
        let updated = replacement(previous, route, origin);
        routes.insert(name.into(), updated);
        Ok(())
    }

    fn apply_binding(&mut self, workflow: ResourceId, binding: EffectiveLandingBinding) {
        let previous = self.catalog.bindings.remove(&workflow);
        let origin = binding.landing.origin.clone();
        let updated = replacement(previous, binding, origin);
        self.catalog.bindings.insert(workflow, updated);
    }

    fn load_type(&mut self, reference: &ResolvedReference) -> Result<(), GraphError> {
        if self
            .catalog
            .resources
            .types
            .contains_key(&reference.identity)
        {
            return Ok(());
        }
        let definition =
            Resolver::new(self.graphs[&reference.identity.bundle]).issue_type(reference)?;
        self.load_guidance(definition.guidance.as_ref())?;
        self.catalog
            .resources
            .types
            .insert(reference.identity.clone(), definition);
        Ok(())
    }

    fn load_agent(&mut self, reference: &ResolvedReference) -> Result<(), GraphError> {
        if self
            .catalog
            .resources
            .agents
            .contains_key(&reference.identity)
        {
            return Ok(());
        }
        let definition = Resolver::new(self.graphs[&reference.identity.bundle]).agent(reference)?;
        if definition.tools.is_none() {
            return Err(error(
                Some(reference.origin.clone()),
                "active agent requires a declared/inherited tool policy; no unrestricted fallback",
            ));
        }
        self.load_guidance(definition.instructions.as_ref())?;
        self.load_guidance(definition.guidance.as_ref())?;
        self.catalog
            .resources
            .agents
            .insert(reference.identity.clone(), definition);
        Ok(())
    }

    fn load_workflow(&mut self, reference: &ResolvedReference) -> Result<(), GraphError> {
        if self
            .catalog
            .resources
            .workflows
            .contains_key(&reference.identity)
        {
            return Ok(());
        }
        let definition =
            Resolver::new(self.graphs[&reference.identity.bundle]).workflow(reference)?;
        if definition.workspace.is_none() || definition.deliverable.is_none() {
            return Err(error(
                Some(reference.origin.clone()),
                "active workflow requires declared/inherited workspace and deliverable",
            ));
        }
        if matches!(
            definition.deliverable.as_ref().map(|field| &field.value),
            Some(Deliverable::Branch)
        ) && !matches!(
            definition.workspace.as_ref().map(|field| &field.value),
            Some(Workspace::IssueWorktree)
        ) {
            return Err(error(
                Some(reference.origin.clone()),
                "branch deliverable requires an issue_worktree workspace",
            ));
        }
        self.load_guidance(definition.guidance.as_ref())?;
        if let Some(gates) = &definition.gates {
            let mut seen = std::collections::BTreeSet::new();
            for reference in &gates.value {
                if !seen.insert(reference.identity.clone()) {
                    return Err(error(
                        Some(reference.origin.clone()),
                        "duplicate optional gate identity",
                    ));
                }
                self.load_gate(reference)?;
                if matches!(
                    self.catalog.resources.gates[&reference.identity]
                        .purpose
                        .as_ref()
                        .map(|field| &field.value),
                    Some(super::gates::GatePurpose::Completion)
                ) {
                    return Err(error(
                        Some(reference.origin.clone()),
                        "completion gates must be contributed by a landing binding, not an optional workflow list",
                    ));
                }
            }
        }
        self.catalog
            .resources
            .workflows
            .insert(reference.identity.clone(), definition);
        Ok(())
    }

    fn load_landing(&mut self, reference: &ResolvedReference) -> Result<(), GraphError> {
        if self
            .catalog
            .resources
            .landings
            .contains_key(&reference.identity)
        {
            return Ok(());
        }
        let definition =
            Resolver::new(self.graphs[&reference.identity.bundle]).landing(reference)?;
        if definition.kind.is_none() {
            return Err(error(
                Some(reference.origin.clone()),
                "active landing requires a declared/inherited kind",
            ));
        }
        self.load_guidance(definition.guidance.as_ref())?;
        if let Some(gate) = &definition.gate {
            self.load_gate(&gate.value)?;
        }
        self.catalog
            .resources
            .landings
            .insert(reference.identity.clone(), definition);
        Ok(())
    }

    fn load_gate(&mut self, reference: &ResolvedReference) -> Result<(), GraphError> {
        if !self
            .catalog
            .resources
            .gates
            .contains_key(&reference.identity)
        {
            let definition =
                Resolver::new(self.graphs[&reference.identity.bundle]).gate(reference)?;
            if let Some(pool) = &definition.pool
                && !self.catalog.settings.queue.pools.contains_key(&pool.value)
            {
                return Err(error(
                    pool.origins.last().cloned(),
                    format!(
                        "unknown gate pool {:?}; declare a positive capacity under [queue.pools] in TRK_HOME/config.toml",
                        pool.value.as_str()
                    ),
                ));
            }
            self.catalog
                .resources
                .gates
                .insert(reference.identity.clone(), definition);
        }
        Ok(())
    }

    fn load_compute(&mut self, reference: &ResolvedReference) -> Result<(), GraphError> {
        if self
            .catalog
            .resources
            .compute
            .contains_key(&reference.identity)
        {
            return Ok(());
        }
        let definition =
            Resolver::new(self.graphs[&reference.identity.bundle]).compute(reference)?;
        let harness = definition.harness.as_ref().ok_or_else(|| {
            error(
                Some(reference.origin.clone()),
                "active compute profile requires a declared/inherited harness",
            )
        })?;
        self.load_harness(&harness.value)?;
        self.catalog
            .resources
            .compute
            .insert(reference.identity.clone(), definition);
        Ok(())
    }

    fn load_harness(&mut self, reference: &ResolvedReference) -> Result<(), GraphError> {
        if self
            .catalog
            .resources
            .harnesses
            .contains_key(&reference.identity)
        {
            return Ok(());
        }
        let definition =
            Resolver::new(self.graphs[&reference.identity.bundle]).harness(reference)?;
        if definition
            .command
            .as_ref()
            .is_none_or(|f| f.value.trim().is_empty())
        {
            return Err(error(
                Some(reference.origin.clone()),
                "active harness requires a declared/inherited command",
            ));
        }
        self.catalog
            .resources
            .harnesses
            .insert(reference.identity.clone(), definition);
        Ok(())
    }

    fn load_guidance(
        &mut self,
        guidance: Option<&Field<Vec<ResolvedReference>>>,
    ) -> Result<(), GraphError> {
        if let Some(guidance) = guidance {
            for reference in &guidance.value {
                self.load_prompt(reference)?;
            }
        }
        Ok(())
    }

    fn load_prompt(&mut self, reference: &ResolvedReference) -> Result<(), GraphError> {
        if self
            .catalog
            .resources
            .prompts
            .contains_key(&reference.identity)
        {
            return Ok(());
        }
        let definition =
            Resolver::new(self.graphs[&reference.identity.bundle]).prompt(reference)?;
        // Insert before walking append edges: references are finite identities;
        // parent cycles are diagnosed separately by the inheritance resolver.
        let guidance = definition.guidance.clone();
        self.catalog
            .resources
            .prompts
            .insert(reference.identity.clone(), definition);
        self.load_guidance(guidance.as_ref())
    }
}

/// Shared by activation and final (possibly overridden) plan compilation.
///
/// # Errors
/// Rejects tool modes and integration transports the adapter cannot enforce.
pub fn validate_execution(
    policies: Option<&BTreeMap<super::ToolMode, Vec<String>>>,
    supported: Option<&[super::IntegrationTransport]>,
    mode: super::ToolMode,
    transports: impl IntoIterator<Item = super::IntegrationTransport>,
) -> Result<(), String> {
    if !policies.is_some_and(|policies| policies.contains_key(&mode)) {
        return Err(format!("adapter cannot enforce tool mode {mode:?}"));
    }
    for transport in transports {
        if !supported.unwrap_or_default().contains(&transport) {
            return Err(format!("adapter cannot deliver {transport:?} integrations"));
        }
    }
    Ok(())
}

fn overlay_compute(target: &mut EffectiveComputeSelection, source: EffectiveComputeSelection) {
    for (target, source) in [
        (&mut target.default, source.default),
        (&mut target.small, source.small),
        (&mut target.standard, source.standard),
        (&mut target.hard, source.hard),
    ] {
        if let Some(source) = source {
            let mut origins = target.take().map_or_else(Vec::new, |field| field.origins);
            origins.extend(source.origins);
            *target = Some(Field {
                value: source.value,
                origins,
            });
        }
    }
}
