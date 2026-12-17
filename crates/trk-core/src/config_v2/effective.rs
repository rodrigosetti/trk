//! Typed, selected-resource inheritance, separate from activation.

use std::collections::{BTreeMap, BTreeSet};

use super::gates::{
    GateCompletionPolicy, GateConstraints, GateDisplay, GateHandler, GateLock, GateParameter,
    GatePurpose, GateReceipt, GateSchedule,
};
use super::graph::{
    BundleId, GraphError, ImportGraph, ResolvedReference, ResourceId, ResourceKind, SourceLocation,
};
use super::{
    Bindings, Briefing, ComputeSelection, Deliverable, Integration, IntegrationTransport,
    LandingKind, Name, Prompt, PromptRef, Reasoning, RepositoryPolicy, Route, ToolMode, ToolPolicy,
    Workspace,
};

/// Every declaration contributing to this field, oldest first, including replacements.
#[derive(Debug, Clone, serde::Serialize)]
pub struct Field<T> {
    pub value: T,
    pub origins: Vec<SourceLocation>,
}

fn replace<T>(inherited: &mut Option<Field<T>>, replacement: Option<Field<T>>) {
    if let Some(mut replacement) = replacement {
        if let Some(previous) = inherited.take() {
            let mut origins = previous.origins;
            origins.append(&mut replacement.origins);
            replacement.origins = origins;
        }
        *inherited = Some(replacement);
    }
}

macro_rules! effective {
    ($name:ident { $($field:ident: $ty:ty),* $(,)? }) => {
        #[derive(Debug, Clone, Default)]
        pub struct $name {
            /// Ancestors before descendants, retaining each incoming reference.
            pub lineage: Vec<ResolvedReference>,
            $(pub $field: Option<Field<$ty>>),*
        }

        impl $name {
            fn inherit(self, mut parent: Self) -> Self {
                $(replace(&mut parent.$field, self.$field);)*
                parent.lineage.extend(self.lineage);
                parent
            }
        }
    };
}

effective!(EffectiveComposition {
    description: String,
    types: BTreeMap<Name, ResolvedReference>,
    routes: BTreeMap<Name, EffectiveRoute>,
    bindings: BTreeMap<ResourceId, EffectiveLandingBinding>,
    compute: EffectiveComputeSelection,
    default_type: Name,
    default_type_without_repository: Name,
});
effective!(EffectiveIssueType {
    description: String,
    repository: RepositoryPolicy,
    fields: Vec<Name>,
    guidance: Vec<ResolvedReference>,
});

impl EffectiveIssueType {
    /// No authored origin means the compatibility default, never a wider policy.
    pub fn repository_policy(&self) -> RepositoryPolicy {
        self.repository
            .as_ref()
            .map(|f| f.value)
            .unwrap_or_default()
    }
}

effective!(EffectiveAgent {
    description: String,
    instructions: Vec<ResolvedReference>,
    guidance: Vec<ResolvedReference>,
    tools: ToolPolicy,
    integrations: BTreeMap<Name, Integration>,
});
effective!(EffectiveWorkflow {
    description: String,
    workspace: Workspace,
    deliverable: Deliverable,
    guidance: Vec<ResolvedReference>,
    gates: Vec<ResolvedReference>,
});
effective!(EffectiveLanding {
    description: String,
    kind: LandingKind,
    guidance: Vec<ResolvedReference>,
    gate: ResolvedReference,
});
effective!(EffectiveGate {
    locks: Vec<GateLock>,
    pool: Name,
    description: String,
    parameters: BTreeMap<Name, GateParameter>,
    handler: GateHandler,
    purpose: GatePurpose,
    completion_policy: GateCompletionPolicy,
    permissions: Vec<String>,
    display: GateDisplay,
    constraints: GateConstraints,
    schedule: GateSchedule,
    receipt: GateReceipt,
    interval: String,
    timeout: String,
});
effective!(EffectiveComputeProfile {
    description: String,
    harness: ResolvedReference,
    model: String,
    reasoning: Reasoning,
});
effective!(EffectiveHarness {
    description: String,
    command: String,
    args: Vec<String>,
    args_json: String,
    env: BTreeMap<String, String>,
    files: BTreeMap<String, String>,
    model_args: Vec<String>,
    reasoning_args: BTreeMap<Reasoning, Vec<String>>,
    models: BTreeMap<String, Vec<Reasoning>>,
    tool_policy: BTreeMap<ToolMode, Vec<String>>,
    integrations: Vec<IntegrationTransport>,
    briefing: Briefing,
});

#[derive(Debug, Clone, Default)]
pub struct EffectiveComputeSelection {
    pub default: Option<Field<ResolvedReference>>,
    pub small: Option<Field<ResolvedReference>>,
    pub standard: Option<Field<ResolvedReference>>,
    pub hard: Option<Field<ResolvedReference>>,
}

#[derive(Debug, Clone)]
pub struct EffectiveRoute {
    pub issue_type: Option<ResolvedReference>,
    pub agent: ResolvedReference,
    pub workflow: ResolvedReference,
    pub origin: SourceLocation,
}

#[derive(Debug, Clone)]
pub struct EffectiveLandingBinding {
    pub workflow: ResolvedReference,
    pub landing: ResolvedReference,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PromptContent {
    Inline(String),
    File { path: String, owner: BundleId },
}

#[derive(Debug, Clone)]
pub struct EffectivePrompt {
    pub lineage: Vec<ResolvedReference>,
    pub content: Field<PromptContent>,
    pub guidance: Option<Field<Vec<ResolvedReference>>>,
}

fn nested<T>(field: &[&str], name: &str, f: impl FnOnce(&[&str]) -> T) -> T {
    let mut path = Vec::with_capacity(field.len() + 1);
    path.extend_from_slice(field);
    path.push(name);
    f(&path)
}

pub fn resolve_route(
    graph: &ImportGraph<'_>,
    bundle: &BundleId,
    route: &Route,
    field: &[&str],
) -> Result<EffectiveRoute, GraphError> {
    Ok(EffectiveRoute {
        issue_type: route
            .issue_type
            .as_ref()
            .map(|reference| {
                nested(field, "type", |path| {
                    graph.resolve(bundle, ResourceKind::Type, reference.as_str(), path)
                })
            })
            .transpose()?,
        agent: nested(field, "agent", |path| {
            graph.resolve(bundle, ResourceKind::Agent, route.agent.as_str(), path)
        })?,
        workflow: nested(field, "workflow", |path| {
            graph.resolve(
                bundle,
                ResourceKind::Workflow,
                route.workflow.as_str(),
                path,
            )
        })?,
        origin: graph.location(bundle, field),
    })
}

pub fn resolve_bindings(
    graph: &ImportGraph<'_>,
    bundle: &BundleId,
    bindings: &Bindings,
    field: &[&str],
) -> Result<BTreeMap<ResourceId, EffectiveLandingBinding>, GraphError> {
    nested(field, "landing", |path| {
        let mut resolved = BTreeMap::new();
        for (workflow, landing) in &bindings.landing {
            let binding = nested(
                path,
                workflow.as_str(),
                |path| -> Result<EffectiveLandingBinding, GraphError> {
                    Ok(EffectiveLandingBinding {
                        workflow: graph.resolve(
                            bundle,
                            ResourceKind::Workflow,
                            workflow.as_str(),
                            path,
                        )?,
                        landing: graph.resolve(
                            bundle,
                            ResourceKind::Landing,
                            landing.as_str(),
                            path,
                        )?,
                    })
                },
            )?;
            if resolved.contains_key(&binding.workflow.identity) {
                return Err(GraphError {
                    origin: Some(Box::new(binding.workflow.origin.clone())),
                    import_chain: binding.workflow.import_chain.clone(),
                    message: format!(
                        "duplicate landing binding for workflow {:?}",
                        binding.workflow.identity
                    ),
                });
            }
            resolved.insert(binding.workflow.identity.clone(), binding);
        }
        Ok(resolved)
    })
}

pub fn resolve_compute_selection(
    graph: &ImportGraph<'_>,
    bundle: &BundleId,
    selection: &ComputeSelection,
    field: &[&str],
) -> Result<EffectiveComputeSelection, GraphError> {
    let resolve = |reference: Option<&super::ComputeRef>,
                   path: &[&str]|
     -> Result<Option<Field<ResolvedReference>>, GraphError> {
        reference
            .map(|reference| {
                let value =
                    graph.resolve(bundle, ResourceKind::Compute, reference.as_str(), path)?;
                Ok(Field {
                    value,
                    origins: vec![graph.location(bundle, path)],
                })
            })
            .transpose()
    };
    let default = nested(field, "default", |path| {
        resolve(selection.default.as_ref(), path)
    })?;
    let mut effective = EffectiveComputeSelection {
        default,
        ..Default::default()
    };
    if let Some(difficulty) = &selection.by_difficulty {
        nested(field, "by_difficulty", |path| -> Result<(), GraphError> {
            effective.small = nested(path, "small", |path| {
                resolve(difficulty.small.as_ref(), path)
            })?;
            effective.standard = nested(path, "standard", |path| {
                resolve(difficulty.standard.as_ref(), path)
            })?;
            effective.hard = nested(path, "hard", |path| resolve(difficulty.hard.as_ref(), path))?;
            Ok(())
        })?;
    }
    Ok(effective)
}

/// Resolves only resources explicitly requested by the activation layer.
/// No memoization is needed: inherited values are owned and moved into the child.
pub struct Resolver<'g, 'p> {
    graph: &'g ImportGraph<'p>,
}

// Each resource's own references are resolved before applying parent inheritance.
// The macro only shares traversal mechanics; field semantics remain typed below.
macro_rules! resolve_resource {
    ([$($public:ident)?], $inner:ident, $kind:ident, $($map:ident).+, $effective:ident,
     |$this:ident, $authored:ident, $reference:ident| $own:block $(, $append:ident)?) => {
        $(pub fn $public(&self, reference: &ResolvedReference) -> Result<$effective, GraphError> {
            self.$inner(reference, &mut Vec::new())
        })?

        fn $inner(&self, reference: &ResolvedReference, stack: &mut Vec<ResolvedReference>) -> Result<$effective, GraphError> {
            self.traverse(reference, ResourceKind::$kind, stack, |stack| {
                let $reference = reference;
                let $this = self;
                let manifest = self.graph.manifest(&reference.identity.bundle);
                let map = &manifest.$($map).+;
                let $authored = definition(map, &reference.identity.name);
                let own: $effective = $own;
                $(let appended = self.prompt_list(reference, &$authored.$append, stringify!($append))?;)?
                let parent = if let Some(parent) = &$authored.extends {
                    let parent = self.reference(reference, ResourceKind::$kind, parent.as_str(), "extends")?;
                    self.$inner(&parent, stack)?
                } else {
                    $effective::default()
                };
                let effective = own.inherit(parent);
                $(let mut effective = effective;
                self.append_guidance(&mut effective.guidance, appended, reference, stringify!($append));)?
                Ok(effective)
            })
        }
    };
}

fn definition<'a, T>(map: &'a BTreeMap<Name, T>, name: &str) -> &'a T {
    // Identities are produced by ImportGraph, which already checks existence.
    map.iter().find(|(key, _)| key.as_str() == name).unwrap().1
}

impl<'g, 'p> Resolver<'g, 'p> {
    pub fn new(graph: &'g ImportGraph<'p>) -> Self {
        Self { graph }
    }

    fn traverse<T>(
        &self,
        reference: &ResolvedReference,
        kind: ResourceKind,
        stack: &mut Vec<ResolvedReference>,
        resolve: impl FnOnce(&mut Vec<ResolvedReference>) -> Result<T, GraphError>,
    ) -> Result<T, GraphError> {
        if reference.identity.kind != kind {
            return Err(GraphError {
                origin: Some(Box::new(reference.origin.clone())),
                import_chain: reference.import_chain.clone(),
                message: format!(
                    "expected {} resource, found {:?}",
                    kind.namespace(),
                    reference.identity
                ),
            });
        }
        if stack
            .iter()
            .any(|ancestor| ancestor.identity == reference.identity)
        {
            let chain = stack
                .iter()
                .chain(std::iter::once(reference))
                .map(|entry| {
                    format!(
                        "{:?}:{}.{}",
                        entry.identity.bundle,
                        entry.identity.kind.namespace(),
                        entry.identity.name
                    )
                })
                .collect::<Vec<_>>()
                .join(" -> ");
            return Err(GraphError {
                origin: Some(Box::new(reference.origin.clone())),
                import_chain: stack
                    .iter()
                    .flat_map(|entry| entry.import_chain.iter())
                    .chain(reference.import_chain.iter())
                    .cloned()
                    .collect(),
                message: format!("resource inheritance cycle: {chain}"),
            });
        }
        stack.push(reference.clone());
        let result = resolve(stack);
        stack.pop();
        result
    }

    fn path<T>(
        &self,
        reference: &ResolvedReference,
        field: &str,
        f: impl FnOnce(&[&str]) -> T,
    ) -> T {
        let id = &reference.identity;
        if id.kind == ResourceKind::Compute {
            f(&["compute", "profiles", &id.name, field])
        } else {
            f(&[id.kind.namespace(), &id.name, field])
        }
    }

    fn field<T: Clone>(
        &self,
        reference: &ResolvedReference,
        name: &str,
        value: &Option<T>,
    ) -> Option<Field<T>> {
        value
            .as_ref()
            .map(|value| self.wrap(reference, name, value.clone()))
    }

    fn wrap<T>(&self, reference: &ResolvedReference, name: &str, value: T) -> Field<T> {
        Field {
            value,
            origins: vec![self.path(reference, name, |path| {
                self.graph.location(&reference.identity.bundle, path)
            })],
        }
    }

    fn reference(
        &self,
        owner: &ResolvedReference,
        kind: ResourceKind,
        reference: &str,
        field: &str,
    ) -> Result<ResolvedReference, GraphError> {
        self.path(owner, field, |path| {
            self.graph
                .resolve(&owner.identity.bundle, kind, reference, path)
        })
    }

    fn prompts(
        &self,
        owner: &ResolvedReference,
        references: &Option<Vec<PromptRef>>,
        field: &str,
    ) -> Result<Option<Field<Vec<ResolvedReference>>>, GraphError> {
        references
            .as_ref()
            .map(|references| {
                let value = self.prompt_list(owner, references, field)?;
                Ok(self.wrap(owner, field, value))
            })
            .transpose()
    }

    fn prompt_list(
        &self,
        owner: &ResolvedReference,
        references: &[PromptRef],
        field: &str,
    ) -> Result<Vec<ResolvedReference>, GraphError> {
        self.path(owner, field, |path| {
            references
                .iter()
                .enumerate()
                .map(|(index, reference)| {
                    nested(path, &index.to_string(), |path| {
                        self.graph.resolve(
                            &owner.identity.bundle,
                            ResourceKind::Prompt,
                            reference.as_str(),
                            path,
                        )
                    })
                })
                .collect()
        })
    }

    fn append_guidance(
        &self,
        guidance: &mut Option<Field<Vec<ResolvedReference>>>,
        appended: Vec<ResolvedReference>,
        owner: &ResolvedReference,
        field: &str,
    ) {
        if appended.is_empty() {
            return;
        }
        let origin = self.path(owner, field, |path| {
            self.graph.location(&owner.identity.bundle, path)
        });
        if let Some(guidance) = guidance {
            guidance.value.extend(appended);
            guidance.origins.push(origin);
        } else {
            *guidance = Some(Field {
                value: appended,
                origins: vec![origin],
            });
        }
    }

    resolve_resource!(
        [composition],
        composition_inner,
        Composition,
        compositions,
        EffectiveComposition,
        |this, authored, reference| {
            let bundle = &reference.identity.bundle;
            let types = authored
                .types
                .as_ref()
                .map(|types| {
                    let value = this.path(reference, "types", |path| {
                        types
                            .iter()
                            .map(|(name, target)| {
                                let target = nested(path, name.as_str(), |path| {
                                    this.graph.resolve(
                                        bundle,
                                        ResourceKind::Type,
                                        target.as_str(),
                                        path,
                                    )
                                })?;
                                Ok((name.clone(), target))
                            })
                            .collect::<Result<_, GraphError>>()
                    })?;
                    Ok::<_, GraphError>(this.wrap(reference, "types", value))
                })
                .transpose()?;
            let routes = authored
                .routes
                .as_ref()
                .map(|routes| {
                    let value = this.path(reference, "routes", |path| {
                        routes
                            .iter()
                            .map(|(name, route)| {
                                Ok((
                                    name.clone(),
                                    nested(path, name.as_str(), |path| {
                                        resolve_route(this.graph, bundle, route, path)
                                    })?,
                                ))
                            })
                            .collect::<Result<_, GraphError>>()
                    })?;
                    Ok::<_, GraphError>(this.wrap(reference, "routes", value))
                })
                .transpose()?;
            let bindings = authored
                .bindings
                .as_ref()
                .map(|bindings| {
                    let value = this.path(reference, "bindings", |path| {
                        resolve_bindings(this.graph, bundle, bindings, path)
                    })?;
                    Ok::<_, GraphError>(this.wrap(reference, "bindings", value))
                })
                .transpose()?;
            let compute = authored
                .compute
                .as_ref()
                .map(|compute| {
                    let value = this.path(reference, "compute", |path| {
                        resolve_compute_selection(this.graph, bundle, compute, path)
                    })?;
                    Ok::<_, GraphError>(this.wrap(reference, "compute", value))
                })
                .transpose()?;
            EffectiveComposition {
                lineage: vec![reference.clone()],
                description: this.field(reference, "description", &authored.description),
                types,
                routes,
                bindings,
                compute,
                default_type: this.field(reference, "default_type", &authored.default_type),
                default_type_without_repository: this.field(
                    reference,
                    "default_type_without_repository",
                    &authored.default_type_without_repository,
                ),
            }
        }
    );

    pub fn issue_type(
        &self,
        reference: &ResolvedReference,
    ) -> Result<EffectiveIssueType, GraphError> {
        let effective = self.type_inner(reference, &mut Vec::new())?;
        let fields = effective.fields.as_ref().ok_or_else(|| GraphError {
            origin: Some(Box::new(self.path(reference, "fields", |path| {
                self.graph.location(&reference.identity.bundle, path)
            }))),
            import_chain: reference.import_chain.clone(),
            message: format!(
                "effective type {:?} must declare or inherit fields (use fields = [] for none)",
                reference.identity
            ),
        })?;
        let mut seen = BTreeSet::new();
        for name in &fields.value {
            if !seen.insert(name) {
                return Err(GraphError {
                    origin: fields.origins.last().cloned().map(Box::new),
                    import_chain: reference.import_chain.clone(),
                    message: format!(
                        "duplicate creation field {:?} in type {:?}",
                        name.as_str(),
                        reference.identity
                    ),
                });
            }
        }
        Ok(effective)
    }

    resolve_resource!(
        [],
        type_inner,
        Type,
        types,
        EffectiveIssueType,
        |this, authored, reference| {
            EffectiveIssueType {
                lineage: vec![reference.clone()],
                description: this.field(reference, "description", &authored.description),
                repository: this.field(reference, "repository", &authored.repository),
                fields: this.field(reference, "fields", &authored.fields),
                guidance: this.prompts(reference, &authored.guidance, "guidance")?,
            }
        },
        append_guidance
    );

    resolve_resource!(
        [agent],
        agent_inner,
        Agent,
        agents,
        EffectiveAgent,
        |this, authored, reference| {
            EffectiveAgent {
                lineage: vec![reference.clone()],
                description: this.field(reference, "description", &authored.description),
                instructions: this.prompts(reference, &authored.instructions, "instructions")?,
                guidance: this.prompts(reference, &authored.guidance, "guidance")?,
                tools: this.field(reference, "tools", &authored.tools),
                integrations: this.field(reference, "integrations", &authored.integrations),
            }
        },
        append_guidance
    );

    resolve_resource!(
        [workflow],
        workflow_inner,
        Workflow,
        workflows,
        EffectiveWorkflow,
        |this, authored, reference| {
            EffectiveWorkflow {
                lineage: vec![reference.clone()],
                description: this.field(reference, "description", &authored.description),
                workspace: this.field(reference, "workspace", &authored.workspace),
                deliverable: this.field(reference, "deliverable", &authored.deliverable),
                guidance: this.prompts(reference, &authored.guidance, "guidance")?,
                gates: authored
                    .gates
                    .as_ref()
                    .map(|gates| {
                        let value = this.path(reference, "gates", |path| {
                            gates
                                .iter()
                                .enumerate()
                                .map(|(index, gate)| {
                                    nested(path, &index.to_string(), |path| {
                                        this.graph.resolve(
                                            &reference.identity.bundle,
                                            ResourceKind::Gate,
                                            gate.as_str(),
                                            path,
                                        )
                                    })
                                })
                                .collect::<Result<Vec<_>, GraphError>>()
                        })?;
                        Ok::<_, GraphError>(this.wrap(reference, "gates", value))
                    })
                    .transpose()?,
            }
        },
        append_guidance
    );

    resolve_resource!(
        [landing],
        landing_inner,
        Landing,
        landings,
        EffectiveLanding,
        |this, authored, reference| {
            EffectiveLanding {
                lineage: vec![reference.clone()],
                description: this.field(reference, "description", &authored.description),
                kind: this.field(reference, "kind", &authored.kind),
                guidance: this.prompts(reference, &authored.guidance, "guidance")?,
                gate: authored
                    .gate
                    .as_ref()
                    .map(|gate| {
                        let value =
                            this.reference(reference, ResourceKind::Gate, gate.as_str(), "gate")?;
                        Ok::<_, GraphError>(this.wrap(reference, "gate", value))
                    })
                    .transpose()?,
            }
        },
        append_guidance
    );

    pub fn gate(&self, reference: &ResolvedReference) -> Result<EffectiveGate, GraphError> {
        let mut effective = self.gate_inner(reference, &mut Vec::new())?;
        // Concurrent execution is an explicit opt-in for each definition,
        // not authority inherited by a different handler via `extends`.
        if effective
            .locks
            .as_ref()
            .and_then(|f| f.origins.last())
            .is_some_and(|origin| {
                origin.bundle != reference.identity.bundle
                    || origin.field.get(1) != Some(&reference.identity.name)
            })
        {
            effective.locks = None;
        }
        if let Some(parameters) = &mut effective.parameters {
            for parameter in parameters.value.values_mut() {
                parameter.resolve_defaults();
            }
        }
        effective.validate_definition().map_err(|error| {
            let field = error.field.split('.').next().unwrap();
            let origins = match field {
                "locks" => effective.locks.as_ref().map(|field| &field.origins),
                "description" => effective.description.as_ref().map(|field| &field.origins),
                "parameters" => effective.parameters.as_ref().map(|field| &field.origins),
                "handler" => effective.handler.as_ref().map(|field| &field.origins),
                "purpose" => effective.purpose.as_ref().map(|field| &field.origins),
                "completion_policy" => effective
                    .completion_policy
                    .as_ref()
                    .map(|field| &field.origins),
                "permissions" => effective.permissions.as_ref().map(|field| &field.origins),
                "display" => effective.display.as_ref().map(|field| &field.origins),
                "constraints" => effective.constraints.as_ref().map(|field| &field.origins),
                "schedule" => effective.schedule.as_ref().map(|field| &field.origins),
                "receipt" => effective.receipt.as_ref().map(|field| &field.origins),
                "interval" => effective.interval.as_ref().map(|field| &field.origins),
                "timeout" => effective.timeout.as_ref().map(|field| &field.origins),
                _ => None,
            };
            let origin = if let Some(origin) = origins.and_then(|origins| origins.last()) {
                let mut path: Vec<_> = origin.field.iter().map(String::as_str).collect();
                path.extend(error.field.split('.').skip(1));
                self.graph.location(&origin.bundle, &path)
            } else {
                self.path(reference, field, |path| {
                    self.graph.location(&reference.identity.bundle, path)
                })
            };
            GraphError {
                origin: Some(Box::new(origin)),
                import_chain: reference.import_chain.clone(),
                message: error.to_string(),
            }
        })?;
        Ok(effective)
    }

    resolve_resource!(
        [],
        gate_inner,
        Gate,
        gates,
        EffectiveGate,
        |this, authored, reference| {
            EffectiveGate {
                lineage: vec![reference.clone()],
                locks: this.field(reference, "locks", &authored.locks),
                pool: this.field(reference, "pool", &authored.pool),
                description: this.field(reference, "description", &authored.description),
                parameters: this.field(reference, "parameters", &authored.parameters),
                handler: this.field(reference, "handler", &authored.handler),
                purpose: this.field(reference, "purpose", &authored.purpose),
                completion_policy: this.field(
                    reference,
                    "completion_policy",
                    &authored.completion_policy,
                ),
                permissions: this.field(reference, "permissions", &authored.permissions),
                display: this.field(reference, "display", &authored.display),
                constraints: this.field(reference, "constraints", &authored.constraints),
                schedule: this.field(reference, "schedule", &authored.schedule),
                receipt: this.field(reference, "receipt", &authored.receipt),
                interval: this.field(reference, "interval", &authored.interval),
                timeout: this.field(reference, "timeout", &authored.timeout),
            }
        }
    );

    resolve_resource!(
        [compute],
        compute_inner,
        Compute,
        compute.profiles,
        EffectiveComputeProfile,
        |this, authored, reference| {
            let harness = authored
                .harness
                .as_ref()
                .map(|harness| {
                    Ok::<_, GraphError>(this.wrap(
                        reference,
                        "harness",
                        this.reference(
                            reference,
                            ResourceKind::Harness,
                            harness.as_str(),
                            "harness",
                        )?,
                    ))
                })
                .transpose()?;
            EffectiveComputeProfile {
                lineage: vec![reference.clone()],
                description: this.field(reference, "description", &authored.description),
                harness,
                model: this.field(reference, "model", &authored.model),
                reasoning: this.field(reference, "reasoning", &authored.reasoning),
            }
        }
    );

    resolve_resource!(
        [harness],
        harness_inner,
        Harness,
        harnesses,
        EffectiveHarness,
        |this, authored, reference| {
            EffectiveHarness {
                lineage: vec![reference.clone()],
                description: this.field(reference, "description", &authored.description),
                command: this.field(reference, "command", &authored.command),
                args: this.field(reference, "args", &authored.args),
                args_json: this.field(reference, "args_json", &authored.args_json),
                env: this.field(reference, "env", &authored.env),
                files: this.field(reference, "files", &authored.files),
                model_args: this.field(reference, "model_args", &authored.model_args),
                reasoning_args: this.field(reference, "reasoning_args", &authored.reasoning_args),
                models: this.field(reference, "models", &authored.models),
                tool_policy: this.field(reference, "tool_policy", &authored.tool_policy),
                integrations: this.field(reference, "integrations", &authored.integrations),
                briefing: this.field(reference, "briefing", &authored.briefing),
            }
        }
    );

    pub fn prompt(&self, reference: &ResolvedReference) -> Result<EffectivePrompt, GraphError> {
        self.prompt_inner(reference, &mut Vec::new())
    }

    fn prompt_inner(
        &self,
        reference: &ResolvedReference,
        stack: &mut Vec<ResolvedReference>,
    ) -> Result<EffectivePrompt, GraphError> {
        self.traverse(reference, ResourceKind::Prompt, stack, |stack| {
            let authored = definition(
                &self.graph.manifest(&reference.identity.bundle).prompts,
                &reference.identity.name,
            );
            let (parent, content, append) = match authored {
                Prompt::Inline {
                    text,
                    extends,
                    append_guidance,
                } => (
                    extends.as_ref(),
                    Some(self.wrap(reference, "text", PromptContent::Inline(text.clone()))),
                    append_guidance,
                ),
                Prompt::File {
                    path,
                    extends,
                    append_guidance,
                } => (
                    extends.as_ref(),
                    Some(self.wrap(
                        reference,
                        "path",
                        PromptContent::File {
                            path: path.clone(),
                            owner: reference.identity.bundle.clone(),
                        },
                    )),
                    append_guidance,
                ),
                Prompt::Extends {
                    extends,
                    append_guidance,
                } => (Some(extends), None, append_guidance),
            };
            let appended = self.prompt_list(reference, append, "append_guidance")?;
            let parent = parent
                .map(|parent| {
                    let parent = self.reference(
                        reference,
                        ResourceKind::Prompt,
                        parent.as_str(),
                        "extends",
                    )?;
                    self.prompt_inner(&parent, stack)
                })
                .transpose()?;
            let (mut content_field, mut guidance, mut lineage) = match parent {
                Some(parent) => (Some(parent.content), parent.guidance, parent.lineage),
                None => (None, None, Vec::new()),
            };
            lineage.push(reference.clone());
            replace(&mut content_field, content);
            self.append_guidance(&mut guidance, appended, reference, "append_guidance");
            Ok(EffectivePrompt {
                lineage,
                // Every source variant either supplies content or requires a parent.
                content: content_field.unwrap(),
                guidance,
            })
        })
    }
}
