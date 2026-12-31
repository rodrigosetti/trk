//! Explicit schema-2 import graph. Loading exposes names, never activates them.
//!
//! Files are identified by canonical paths. Relative imports are anchored to the
//! canonical declaring file, so a symlink cannot give one identity two contexts.
//! Embedded manifests have versioned, binary-specific identities and no FS fallback.

use std::collections::BTreeMap;
use std::fmt;
use std::ops::Range;
use std::path::{Path, PathBuf};

use serde::de::{self, Deserialize, Deserializer, MapAccess, SeqAccess, Visitor};

use super::Manifest;
pub use super::resources::BundleId;
use super::resources::{Asset, ResourceContext, ResourceProvider, embedded_path, read_asset};

// Dispatch over the grammar's typed maps without copying/erasing references.
macro_rules! with_exports {
    ($manifest:expr, $kind:expr, $map:ident, $body:expr) => {
        match $kind {
            ResourceKind::Composition => {
                let $map = &($manifest).exports.compositions;
                $body
            }
            ResourceKind::Type => {
                let $map = &($manifest).exports.types;
                $body
            }
            ResourceKind::Agent => {
                let $map = &($manifest).exports.agents;
                $body
            }
            ResourceKind::Compute => {
                let $map = &($manifest).exports.compute;
                $body
            }
            ResourceKind::Harness => {
                let $map = &($manifest).exports.harnesses;
                $body
            }
            ResourceKind::Workflow => {
                let $map = &($manifest).exports.workflows;
                $body
            }
            ResourceKind::Landing => {
                let $map = &($manifest).exports.landings;
                $body
            }
            ResourceKind::Prompt => {
                let $map = &($manifest).exports.prompts;
                $body
            }
            ResourceKind::Gate => {
                let $map = &($manifest).exports.gates;
                $body
            }
        }
    };
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, serde::Deserialize, serde::Serialize,
)]
pub enum ResourceKind {
    Composition,
    Type,
    Agent,
    Compute,
    Harness,
    Workflow,
    Landing,
    Prompt,
    Gate,
}

impl ResourceKind {
    #[must_use]
    pub fn namespace(self) -> &'static str {
        match self {
            Self::Composition => "compositions",
            Self::Type => "types",
            Self::Agent => "agents",
            Self::Compute => "compute",
            Self::Harness => "harnesses",
            Self::Workflow => "workflows",
            Self::Landing => "landings",
            Self::Prompt => "prompts",
            Self::Gate => "gates",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
pub struct SourceLocation {
    pub bundle: BundleId,
    pub field: Vec<String>,
    pub span: Range<usize>,
    pub line: usize,
    pub column: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
pub struct ImportHop {
    pub origin: SourceLocation,
    pub alias: String,
    pub spelling: String,
    pub target: BundleId,
}

#[derive(Debug, Clone)]
pub struct GraphError {
    pub origin: Option<Box<SourceLocation>>,
    pub import_chain: Vec<ImportHop>,
    pub message: String,
}

impl std::error::Error for GraphError {}

impl fmt::Display for GraphError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(origin) = &self.origin {
            write!(
                f,
                "{:?}:{}:{} {}: ",
                origin.bundle,
                origin.line,
                origin.column,
                origin.field.join(".")
            )?;
        }
        write!(f, "{}", self.message)?;
        for hop in &self.import_chain {
            write!(
                f,
                "\n  {:?} imports {} = {:?} -> {:?}",
                hop.origin.bundle, hop.alias, hop.spelling, hop.target
            )?;
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, serde::Deserialize, serde::Serialize)]
pub struct ResourceId {
    pub bundle: BundleId,
    pub kind: ResourceKind,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
pub struct ResolvedReference {
    pub identity: ResourceId,
    /// The consuming field, before following any re-export.
    pub origin: SourceLocation,
    /// Public export declarations, from the consumer toward the definition.
    pub exports: Vec<SourceLocation>,
    pub import_chain: Vec<ImportHop>,
}

/// An inspected public export, including inactive resources and inherited origins.
#[derive(Debug)]
pub struct DeclaredExport<'a> {
    pub name: &'a str,
    pub reference: ResolvedReference,
    pub lineage: Vec<ResolvedReference>,
}

struct Bundle {
    manifest: Manifest,
    text: String,
    spans: BTreeMap<Vec<String>, Range<usize>>,
    context: ResourceContext,
    imports: BTreeMap<String, ImportHop>,
    chain: Vec<ImportHop>,
    prior_gate_policy: Option<Box<BundleId>>,
}

pub struct ImportGraph<'a> {
    pub root: BundleId,
    provider: &'a dyn ResourceProvider,
    nodes: BTreeMap<BundleId, Bundle>,
}

impl fmt::Debug for ImportGraph<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ImportGraph")
            .field("root", &self.root)
            .field("bundles", &self.nodes.len())
            .finish_non_exhaustive()
    }
}

impl<'a> ImportGraph<'a> {
    /// The caller selects an absolute entry file; graph resolution never consults
    /// cwd, user configuration, ancestors, or legacy resource search paths.
    ///
    /// # Errors
    /// Reports relative paths, unreadable or invalid manifests, cycles and broken exports.
    pub fn load(path: &Path, provider: &'a dyn ResourceProvider) -> Result<Self, GraphError> {
        if !path.is_absolute() {
            return Err(GraphError {
                origin: None,
                import_chain: vec![],
                message: format!("entry manifest must be absolute: {}", path.display()),
            });
        }
        let canonical = canonical_manifest(path).map_err(|message| GraphError {
            origin: None,
            import_chain: vec![],
            message,
        })?;
        Self::load_root(BundleId::File(canonical), None, provider)
    }

    /// Resolve prospective root bytes without publishing a file. Imports and
    /// assets retain the root's real declaring directory and normal semantics.
    ///
    /// # Errors
    /// Reports invalid paths or manifests, import cycles and broken exports.
    pub fn from_text(
        path: &Path,
        text: &str,
        provider: &'a dyn ResourceProvider,
    ) -> Result<Self, GraphError> {
        let fail = |message| GraphError {
            origin: None,
            import_chain: vec![],
            message,
        };
        if !path.is_absolute() {
            return Err(fail(format!(
                "entry manifest must be absolute: {}",
                path.display()
            )));
        }
        let canonical = if path.exists() {
            canonical_manifest(path).map_err(fail)?
        } else {
            let parent = path
                .parent()
                .ok_or_else(|| fail("root manifest has no parent".into()))?;
            let mut ancestor = parent;
            let real_parent =
                loop {
                    match ancestor.canonicalize() {
                        Ok(real) => {
                            break real.join(parent.strip_prefix(ancestor).map_err(|e| {
                                fail(format!("cannot resolve manifest parent: {e}"))
                            })?);
                        }
                        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                            ancestor = ancestor.parent().ok_or_else(|| {
                                fail(format!(
                                    "cannot resolve manifest parent {}: {error}",
                                    parent.display()
                                ))
                            })?;
                        }
                        Err(error) => {
                            return Err(fail(format!(
                                "cannot resolve manifest parent {}: {error}",
                                parent.display()
                            )));
                        }
                    }
                };
            real_parent.join(
                path.file_name()
                    .ok_or_else(|| fail("root manifest has no filename".into()))?,
            )
        };
        Self::load_root(BundleId::File(canonical), Some(text), provider)
    }

    pub(crate) fn load_root(
        root: BundleId,
        text: Option<&str>,
        provider: &'a dyn ResourceProvider,
    ) -> Result<Self, GraphError> {
        let mut graph = Self {
            root,
            provider,
            nodes: BTreeMap::new(),
        };
        graph.load_bundle(&graph.root.clone(), &mut Vec::new(), &mut Vec::new(), text)?;
        // Validate every explicit public name, including unused re-exports. Other
        // references are checked by catalog/compiler stages in the owner's scope.
        for (id, node) in &graph.nodes {
            for kind in KINDS {
                with_exports!(&node.manifest, kind, map, {
                    for (name, reference) in map {
                        graph.resolve(
                            id,
                            kind,
                            reference.as_str(),
                            &["exports", kind.namespace(), name.as_str()],
                        )?;
                    }
                    Ok::<_, GraphError>(())
                })?;
            }
        }
        Ok(graph)
    }

    /// Keep the validated current import/export namespace, but resolve existing
    /// standard workflow, landing and gate definitions from the recorded release.
    /// Only for revalidating a recorded selection, never for a new launch.
    ///
    /// # Errors
    /// Reports a missing or invalid embedded compatibility tree.
    pub fn use_prior_gate_policy(
        &mut self,
        provider: &'a dyn ResourceProvider,
    ) -> Result<(), GraphError> {
        let Some(current) = self.provider.bundle("builtin:standard@1") else {
            return Ok(());
        };
        if !self.nodes.contains_key(&current.identity()) {
            return Ok(());
        }
        let prior = provider
            .bundle(&current.identifier)
            .ok_or_else(|| GraphError {
                origin: None,
                import_chain: Vec::new(),
                message: "missing prior standard gate policy".into(),
            })?;
        let graph = Self::load_root(prior.identity(), None, provider)?;
        for (id, node) in &mut self.nodes {
            if let BundleId::Builtin {
                identifier,
                manifest,
                ..
            } = id
                && identifier == &current.identifier
            {
                let previous = BundleId::Builtin {
                    identifier: prior.identifier.clone(),
                    version: prior.version.clone(),
                    binary: prior.binary.clone(),
                    manifest: manifest.clone(),
                };
                if graph.nodes.contains_key(&previous) {
                    node.prior_gate_policy = Some(Box::new(previous));
                }
            }
        }
        self.nodes.extend(graph.nodes);
        Ok(())
    }

    #[must_use]
    pub fn manifest(&self, id: &BundleId) -> &Manifest {
        &self.nodes[id].manifest
    }

    pub fn bundles(&self) -> impl Iterator<Item = (&BundleId, &Manifest)> {
        self.nodes.iter().map(|(id, node)| (id, &node.manifest))
    }

    /// Resolve every declared export and its inheritance without activating it.
    /// Failures remain independent so inspection reports all invalid exports.
    #[must_use]
    pub fn inspect_exports(&self) -> Vec<Result<DeclaredExport<'_>, GraphError>> {
        let resolver = super::effective::Resolver::new(self);
        let mut exports = Vec::new();
        for (bundle, manifest) in self.bundles() {
            for kind in KINDS {
                with_exports!(manifest, kind, map, {
                    for (name, target) in map {
                        exports.push(
                            self.resolve(
                                bundle,
                                kind,
                                target.as_str(),
                                &["exports", kind.namespace(), name.as_str()],
                            )
                            .and_then(|reference| {
                                let lineage = match kind {
                                    ResourceKind::Composition => {
                                        resolver.composition(&reference)?.lineage
                                    }
                                    ResourceKind::Type => resolver.issue_type(&reference)?.lineage,
                                    ResourceKind::Agent => resolver.agent(&reference)?.lineage,
                                    ResourceKind::Compute => resolver.compute(&reference)?.lineage,
                                    ResourceKind::Harness => resolver.harness(&reference)?.lineage,
                                    ResourceKind::Workflow => {
                                        resolver.workflow(&reference)?.lineage
                                    }
                                    ResourceKind::Landing => resolver.landing(&reference)?.lineage,
                                    ResourceKind::Prompt => resolver.prompt(&reference)?.lineage,
                                    ResourceKind::Gate => resolver.gate(&reference)?.lineage,
                                };
                                Ok(DeclaredExport {
                                    name: name.as_str(),
                                    reference,
                                    lineage,
                                })
                            }),
                        );
                    }
                });
            }
        }
        exports
    }

    #[must_use]
    pub fn source(&self, id: &BundleId) -> &str {
        &self.nodes[id].text
    }

    pub fn imports(&self, id: &BundleId) -> impl Iterator<Item = &ImportHop> {
        self.nodes[id].imports.values()
    }

    /// Lookup for an external selector, not for references within manifests.
    #[must_use]
    pub fn declares(&self, kind: ResourceKind, spelling: &str) -> bool {
        let mut parts = spelling.split('.');
        match (parts.next(), parts.next(), parts.next()) {
            (Some(alias), Some(_), Some(_)) => self.nodes[&self.root].imports.contains_key(alias),
            (Some(_), Some(name), None) => local_exists(self.manifest(&self.root), kind, name),
            _ => false,
        }
    }

    /// Returns the exact value/table span, or the nearest enclosing declaration
    /// for omitted fields. Field components are not split on dots (quoted keys).
    #[must_use]
    pub fn location(&self, id: &BundleId, field: &[&str]) -> SourceLocation {
        let node = &self.nodes[id];
        let mut key: Vec<String> = field.iter().map(|s| (*s).into()).collect();
        let span = loop {
            if let Some(span) = node.spans.get(&key) {
                break span.clone();
            }
            if key.pop().is_none() {
                break 0..0;
            }
        };
        location(
            id,
            &node.text,
            field.iter().map(|s| (*s).into()).collect(),
            span,
        )
    }

    ///
    /// # Errors
    /// Rejects unresolved names, private imports and references of the wrong kind.
    pub fn resolve(
        &self,
        declaring: &BundleId,
        expected: ResourceKind,
        reference: &str,
        field: &[&str],
    ) -> Result<ResolvedReference, GraphError> {
        let origin = self.location(declaring, field);
        let mut exports = Vec::new();
        let mut import_chain = Vec::new();
        let identity = self
            .resolve_name(
                declaring,
                expected,
                reference,
                &origin,
                &mut exports,
                &mut import_chain,
            )
            .map_err(|mut error| {
                let mut chain = self.nodes[declaring].chain.clone();
                chain.append(&mut error.import_chain);
                error.import_chain = chain;
                error
            })?;
        Ok(ResolvedReference {
            identity,
            origin,
            exports,
            import_chain,
        })
    }

    ///
    /// # Errors
    /// Reports inaccessible resources and paths outside the declaring bundle.
    pub fn read_asset(
        &self,
        declaring: &BundleId,
        spelling: &str,
        field: &[&str],
    ) -> Result<Asset, GraphError> {
        read_asset(&self.nodes[declaring].context, self.provider, spelling).map_err(|message| {
            GraphError {
                origin: Some(Box::new(self.location(declaring, field))),
                import_chain: self.nodes[declaring].chain.clone(),
                message,
            }
        })
    }

    /// An owned, bundle-local reader for template engines requiring static loaders.
    /// Filesystem readers retain only their context; embedded readers retain only
    /// the selected registered bundle, never an ambient resource search path.
    pub fn asset_loader(
        &self,
        declaring: &BundleId,
        field: &[&str],
    ) -> impl Fn(&str) -> Result<Asset, GraphError> + Send + Sync + 'static + use<> {
        let node = &self.nodes[declaring];
        let context = node.context.clone();
        let mut provider = BTreeMap::new();
        if let ResourceContext::Embedded { identifier, .. } = &context
            && let Some(bundle) = self.provider.bundle(identifier)
        {
            provider.insert(identifier.clone(), bundle.clone());
        }
        let origin = self.location(declaring, field);
        let import_chain = node.chain.clone();
        move |spelling| {
            read_asset(&context, &provider, spelling).map_err(|message| GraphError {
                origin: Some(Box::new(origin.clone())),
                import_chain: import_chain.clone(),
                message,
            })
        }
    }

    fn resolve_name(
        &self,
        declaring: &BundleId,
        expected: ResourceKind,
        reference: &str,
        origin: &SourceLocation,
        export_chain: &mut Vec<SourceLocation>,
        chain: &mut Vec<ImportHop>,
    ) -> Result<ResourceId, GraphError> {
        let fail = |message, chain: &Vec<ImportHop>| GraphError {
            origin: Some(Box::new(origin.clone())),
            import_chain: chain.clone(),
            message,
        };
        let mut parts = reference.split('.');
        let (alias, kind, name) = match (parts.next(), parts.next(), parts.next(), parts.next()) {
            (Some(kind), Some(name), None, None) => (None, kind, name),
            (Some(alias), Some(kind), Some(name), None) => (Some(alias), kind, name),
            _ => {
                return Err(fail(
                    format!(
                        "invalid reference {reference:?}; expected {}.<name> or <alias>.{}.<name>; transitive imports are private",
                        expected.namespace(),
                        expected.namespace()
                    ),
                    chain,
                ));
            }
        };
        if kind != expected.namespace() {
            return Err(fail(
                format!(
                    "wrong-kind reference {reference:?}: expected {}, found {kind}",
                    expected.namespace()
                ),
                chain,
            ));
        }
        let node = &self.nodes[declaring];
        if let Some(alias) = alias {
            let hop = node.imports.get(alias).ok_or_else(|| fail(format!("unknown import namespace {alias:?} in {reference:?}; available namespaces: {}", node.imports.keys().cloned().collect::<Vec<_>>().join(", ")), chain))?;
            chain.push(hop.clone());
            let target = &self.nodes[&hop.target];
            let exported = export_target(&target.manifest, expected, name).ok_or_else(|| fail(format!("unknown or private reference {reference:?} in namespace {alias}.{}; available public names: {}", expected.namespace(), export_names(&target.manifest, expected)), chain))?;
            let export_origin =
                self.location(&hop.target, &["exports", expected.namespace(), name]);
            export_chain.push(export_origin.clone());
            self.resolve_name(
                &hop.target,
                expected,
                exported,
                &export_origin,
                export_chain,
                chain,
            )
        } else if local_exists(&node.manifest, expected, name) {
            // A new export may be used by an unrelated workflow. Never invent
            // a historical identity for it or bypass current name resolution.
            let definition = node.prior_gate_policy.as_deref().filter(|prior| {
                matches!(
                    expected,
                    ResourceKind::Workflow | ResourceKind::Landing | ResourceKind::Gate
                ) && local_exists(self.manifest(prior), expected, name)
            });
            Ok(ResourceId {
                bundle: definition.unwrap_or(declaring).clone(),
                kind: expected,
                name: name.into(),
            })
        } else {
            Err(fail(
                format!(
                    "unknown local reference {reference:?}; available {} names: {}",
                    expected.namespace(),
                    local_names(&node.manifest, expected)
                ),
                chain,
            ))
        }
    }

    fn load_bundle(
        &mut self,
        id: &BundleId,
        active: &mut Vec<BundleId>,
        chain: &mut Vec<ImportHop>,
        supplied_text: Option<&str>,
    ) -> Result<(), GraphError> {
        if active.contains(id) {
            return Err(GraphError {
                origin: chain.last().map(|h| Box::new(h.origin.clone())),
                import_chain: chain.clone(),
                message: format!(
                    "import cycle: manifest identity {id:?} is already in the declaring chain"
                ),
            });
        }
        if self.nodes.contains_key(id) {
            return Ok(());
        }
        let error = |message| GraphError {
            origin: chain.last().map(|h| Box::new(h.origin.clone())),
            import_chain: chain.clone(),
            message,
        };
        let (text, context, parse_path) = match id {
            BundleId::File(path) => (
                match supplied_text {
                    Some(text) => text.to_owned(),
                    None => std::fs::read_to_string(path).map_err(|e| {
                        error(format!("cannot read manifest {}: {e}", path.display()))
                    })?,
                },
                ResourceContext::File {
                    manifest: path.clone(),
                },
                path.clone(),
            ),
            BundleId::Builtin {
                identifier,
                manifest,
                ..
            } => {
                let bundle = self.provider.bundle(identifier).ok_or_else(|| {
                    error(format!(
                        "unavailable builtin API {identifier:?}; no fallback API is selected"
                    ))
                })?;
                (
                    bundle.text(manifest).map_err(error)?.into(),
                    ResourceContext::Embedded {
                        identifier: identifier.clone(),
                        manifest: manifest.clone(),
                    },
                    PathBuf::from(format!("{identifier}/{}", manifest.display())),
                )
            }
        };
        let spans = source_spans(&text).map_err(|e| GraphError {
            origin: Some(Box::new(location(
                id,
                &text,
                vec![],
                e.span().unwrap_or(0..0),
            ))),
            import_chain: chain.clone(),
            message: e.message().into(),
        })?;
        let manifest = Manifest::parse(&parse_path, &text).map_err(|e| GraphError {
            origin: Some(Box::new(location(
                id,
                &text,
                field_at(&spans, &e.span),
                e.span,
            ))),
            import_chain: chain.clone(),
            message: e.message,
        })?;
        let imports: Vec<_> = manifest
            .imports
            .iter()
            .map(|(alias, source)| (alias.as_str().to_owned(), source.as_str().to_owned()))
            .collect();
        self.nodes.insert(
            id.clone(),
            Bundle {
                manifest,
                text,
                spans,
                context,
                imports: BTreeMap::new(),
                chain: chain.clone(),
                prior_gate_policy: None,
            },
        );
        active.push(id.clone());
        for (alias, spelling) in imports {
            let origin = self.location(id, &["imports", &alias]);
            let target = self
                .import_target(id, &spelling)
                .map_err(|message| GraphError {
                    origin: Some(Box::new(origin.clone())),
                    import_chain: chain.clone(),
                    message,
                })?;
            let hop = ImportHop {
                origin,
                alias: alias.clone(),
                spelling,
                target: target.clone(),
            };
            self.nodes
                .get_mut(id)
                .ok_or_else(|| GraphError {
                    origin: Some(Box::new(hop.origin.clone())),
                    import_chain: chain.clone(),
                    message: format!("missing declaring bundle {id:?}"),
                })?
                .imports
                .insert(alias, hop.clone());
            chain.push(hop);
            self.load_bundle(&target, active, chain, None)?;
            chain.pop();
        }
        active.pop();
        Ok(())
    }

    fn import_target(&self, declaring: &BundleId, spelling: &str) -> Result<BundleId, String> {
        if spelling.starts_with("builtin:") {
            return self
                .provider
                .bundle(spelling)
                .map(super::resources::EmbeddedBundle::identity)
                .ok_or_else(|| {
                    format!("unavailable builtin API {spelling:?}; no fallback API is selected")
                });
        }
        match &self.nodes[declaring].context {
            ResourceContext::File { manifest } => {
                let path = manifest
                    .parent()
                    .ok_or_else(|| format!("manifest {} has no parent", manifest.display()))?
                    .join(spelling);
                canonical_manifest(&path).map(BundleId::File).map_err(|e| {
                    format!(
                        "import {spelling:?}, anchored at {}: {e}",
                        manifest.display()
                    )
                })
            }
            ResourceContext::Embedded {
                identifier,
                manifest,
            } => {
                let path = embedded_path(manifest, spelling)?;
                let bundle = self
                    .provider
                    .bundle(identifier)
                    .ok_or_else(|| format!("unavailable builtin API {identifier:?}"))?;
                bundle.text(&path)?;
                Ok(BundleId::Builtin {
                    identifier: identifier.clone(),
                    version: bundle.version.clone(),
                    binary: bundle.binary.clone(),
                    manifest: path,
                })
            }
        }
    }
}

fn canonical_manifest(path: &Path) -> Result<PathBuf, String> {
    let canonical = path
        .canonicalize()
        .map_err(|e| format!("cannot resolve manifest {}: {e}", path.display()))?;
    if !canonical.is_file() {
        return Err(format!("manifest {} is not a regular file", path.display()));
    }
    Ok(canonical)
}

fn location(
    bundle: &BundleId,
    text: &str,
    field: Vec<String>,
    span: Range<usize>,
) -> SourceLocation {
    let prefix = &text[..span.start];
    SourceLocation {
        bundle: bundle.clone(),
        field,
        span,
        line: prefix.bytes().filter(|c| *c == b'\n').count() + 1,
        column: prefix.rsplit('\n').next().unwrap_or("").chars().count() + 1,
    }
}

fn field_at(spans: &BTreeMap<Vec<String>, Range<usize>>, target: &Range<usize>) -> Vec<String> {
    spans
        .iter()
        .filter(|(_, span)| span.start <= target.start && span.end >= target.end)
        .min_by_key(|(field, span)| (span.end - span.start, std::cmp::Reverse(field.len())))
        .map(|(field, _)| field.clone())
        .unwrap_or_default()
}

const KINDS: [ResourceKind; 9] = [
    ResourceKind::Composition,
    ResourceKind::Type,
    ResourceKind::Agent,
    ResourceKind::Compute,
    ResourceKind::Harness,
    ResourceKind::Workflow,
    ResourceKind::Landing,
    ResourceKind::Prompt,
    ResourceKind::Gate,
];

fn export_target<'a>(manifest: &'a Manifest, kind: ResourceKind, name: &str) -> Option<&'a str> {
    with_exports!(
        manifest,
        kind,
        map,
        map.iter()
            .find_map(|(key, reference)| (key.as_str() == name).then(|| reference.as_str()))
    )
}

fn export_names(manifest: &Manifest, kind: ResourceKind) -> String {
    with_exports!(
        manifest,
        kind,
        map,
        map.keys()
            .map(super::Name::as_str)
            .collect::<Vec<_>>()
            .join(", ")
    )
}

fn local_exists(manifest: &Manifest, kind: ResourceKind, name: &str) -> bool {
    macro_rules! contains {
        ($map:expr) => {
            $map.keys().any(|key| key.as_str() == name)
        };
    }
    match kind {
        ResourceKind::Composition => contains!(manifest.compositions),
        ResourceKind::Type => contains!(manifest.types),
        ResourceKind::Agent => contains!(manifest.agents),
        ResourceKind::Compute => contains!(manifest.compute.profiles),
        ResourceKind::Harness => contains!(manifest.harnesses),
        ResourceKind::Workflow => contains!(manifest.workflows),
        ResourceKind::Landing => contains!(manifest.landings),
        ResourceKind::Prompt => contains!(manifest.prompts),
        ResourceKind::Gate => contains!(manifest.gates),
    }
}

fn local_names(manifest: &Manifest, kind: ResourceKind) -> String {
    macro_rules! names {
        ($map:expr) => {
            $map.keys()
                .map(|name| name.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        };
    }
    match kind {
        ResourceKind::Composition => names!(manifest.compositions),
        ResourceKind::Type => names!(manifest.types),
        ResourceKind::Agent => names!(manifest.agents),
        ResourceKind::Compute => names!(manifest.compute.profiles),
        ResourceKind::Harness => names!(manifest.harnesses),
        ResourceKind::Workflow => names!(manifest.workflows),
        ResourceKind::Landing => names!(manifest.landings),
        ResourceKind::Prompt => names!(manifest.prompts),
        ResourceKind::Gate => names!(manifest.gates),
    }
}

// Deserialize only source structure and spans, not another copy of scalar data.
// Using Serde's map access preserves quoted/dotted keys and inline/array spans;
// searching source strings would confuse repeated values and comments.
enum SourceNode {
    Map(BTreeMap<String, toml::Spanned<SourceNode>>),
    Seq(Vec<toml::Spanned<SourceNode>>),
    Leaf,
}

impl<'de> Deserialize<'de> for SourceNode {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct NodeVisitor;
        impl<'de> Visitor<'de> for NodeVisitor {
            type Value = SourceNode;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("TOML value")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut access: A) -> Result<Self::Value, A::Error> {
                let mut map = BTreeMap::new();
                while let Some((key, value)) = access.next_entry()? {
                    map.insert(key, value);
                }
                Ok(SourceNode::Map(map))
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut access: A) -> Result<Self::Value, A::Error> {
                let mut seq = Vec::new();
                while let Some(value) = access.next_element()? {
                    seq.push(value);
                }
                Ok(SourceNode::Seq(seq))
            }
            fn visit_str<E: de::Error>(self, _: &str) -> Result<Self::Value, E> {
                Ok(SourceNode::Leaf)
            }
            fn visit_bool<E: de::Error>(self, _: bool) -> Result<Self::Value, E> {
                Ok(SourceNode::Leaf)
            }
            fn visit_i64<E: de::Error>(self, _: i64) -> Result<Self::Value, E> {
                Ok(SourceNode::Leaf)
            }
            fn visit_u64<E: de::Error>(self, _: u64) -> Result<Self::Value, E> {
                Ok(SourceNode::Leaf)
            }
            fn visit_f64<E: de::Error>(self, _: f64) -> Result<Self::Value, E> {
                Ok(SourceNode::Leaf)
            }
        }
        deserializer.deserialize_any(NodeVisitor)
    }
}

fn source_spans(text: &str) -> Result<BTreeMap<Vec<String>, Range<usize>>, toml::de::Error> {
    fn collect(
        node: &toml::Spanned<SourceNode>,
        key: &mut Vec<String>,
        spans: &mut BTreeMap<Vec<String>, Range<usize>>,
    ) -> Range<usize> {
        // TOML reports only the header for ordinary tables. Enclose their
        // children as well; scalar tokens and inline tables keep exact spans.
        let mut span = node.span();
        match node.get_ref() {
            SourceNode::Map(map) => {
                for (name, child) in map {
                    key.push(name.clone());
                    let child_span = collect(child, key, spans);
                    span.start = span.start.min(child_span.start);
                    span.end = span.end.max(child_span.end);
                    key.pop();
                }
            }
            SourceNode::Seq(seq) => {
                for (index, child) in seq.iter().enumerate() {
                    key.push(index.to_string());
                    let child_span = collect(child, key, spans);
                    span.start = span.start.min(child_span.start);
                    span.end = span.end.max(child_span.end);
                    key.pop();
                }
            }
            SourceNode::Leaf => {}
        }
        spans.insert(key.clone(), span.clone());
        span
    }
    let node: toml::Spanned<SourceNode> = toml::from_str(text)?;
    let mut spans = BTreeMap::new();
    collect(&node, &mut Vec::new(), &mut spans);
    Ok(spans)
}
