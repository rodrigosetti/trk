//! Pure schema-2 prompt rendering, with each template confined to its origin bundle.

use std::borrow::Cow;
use std::sync::{Arc, Mutex};

use minijinja::{Environment, UndefinedBehavior};
use serde::Serialize;
use serde_json::{Value, json};
use trk_core::config_v2::effective::{EffectivePrompt, PromptContent, Resolver};
use trk_core::config_v2::graph::{BundleId, ImportGraph, ResolvedReference, SourceLocation};
use trk_core::config_v2::resources::AssetIdentity;
use trk_core::error::{Code, Error, Result};

#[derive(Debug, Clone, Serialize)]
pub struct TemplateSource {
    pub bundle: BundleId,
    pub name: String,
    pub identity: Option<AssetIdentity>,
}

#[derive(Debug, Clone, Serialize)]
pub struct RenderedFragment {
    pub reference: ResolvedReference,
    pub lineage: Vec<ResolvedReference>,
    pub origins: Vec<SourceLocation>,
    pub text: String,
    pub sources: Vec<TemplateSource>,
}

pub struct PlanRenderer<'g, 'p> {
    user: Option<&'g ImportGraph<'p>>,
    project: &'g ImportGraph<'p>,
}

impl<'g, 'p> PlanRenderer<'g, 'p> {
    pub fn new(user: Option<&'g ImportGraph<'p>>, project: &'g ImportGraph<'p>) -> Self {
        Self { user, project }
    }

    pub fn render(
        &self,
        reference: &ResolvedReference,
        context: &Value,
    ) -> Result<Vec<RenderedFragment>> {
        // Explicit DFS frames avoid imposing a guidance-depth limit or consuming
        // the Rust call stack. Only the active path participates in cycle checks.
        enum Frame {
            Enter(ResolvedReference),
            Leave,
        }
        let mut pending = vec![Frame::Enter(reference.clone())];
        let mut chain: Vec<ResolvedReference> = Vec::new();
        let mut fragments = Vec::new();
        while let Some(frame) = pending.pop() {
            let Frame::Enter(reference) = frame else {
                chain.pop();
                continue;
            };
            if chain
                .iter()
                .any(|ancestor| ancestor.identity == reference.identity)
            {
                chain.push(reference);
                return Err(diagnostic("prompt guidance cycle", &chain)
                    .with_hint("remove the cyclic append_guidance reference; guidance must form an acyclic ordered graph"));
            }
            chain.push(reference.clone());
            let graph = self.graph(&reference.identity.bundle).ok_or_else(|| {
                diagnostic(
                    "prompt identity bundle is absent from the supplied import graphs",
                    &chain,
                )
            })?;
            let effective = Resolver::new(graph)
                .prompt(&reference)
                .map_err(|error| diagnostic(&error.to_string(), &chain))?;
            let (text, sources) = render_content(graph, &effective, context).map_err(|error| {
                diagnostic(&error.to_string(), &chain)
                    .with_detail("origins", json!(effective.content.origins))
            })?;
            fragments.push(RenderedFragment {
                reference,
                lineage: effective.lineage,
                origins: effective.content.origins,
                text,
                sources,
            });
            pending.push(Frame::Leave);
            if let Some(guidance) = effective.guidance {
                pending.extend(guidance.value.into_iter().rev().map(Frame::Enter));
            }
        }
        Ok(fragments)
    }

    fn graph(&self, bundle: &BundleId) -> Option<&'g ImportGraph<'p>> {
        if self
            .project
            .bundles()
            .any(|(identity, _)| identity == bundle)
        {
            Some(self.project)
        } else {
            self.user
                .filter(|graph| graph.bundles().any(|(identity, _)| identity == bundle))
        }
    }
}

fn diagnostic(message: &str, chain: &[ResolvedReference]) -> Error {
    let path = chain
        .iter()
        .map(|reference| {
            format!(
                "{:?}:{}.{} at {:?}:{}:{} {}",
                reference.identity.bundle,
                reference.identity.kind.namespace(),
                reference.identity.name,
                reference.origin.bundle,
                reference.origin.line,
                reference.origin.column,
                reference.origin.field.join(".")
            )
        })
        .collect::<Vec<_>>()
        .join(" -> ");
    Error::new(
        Code::ConfigInvalid,
        format!("{message}\nprompt reference chain: {path}"),
    )
    .with_detail("reference_chain", json!(chain))
}

fn inline_identity(bundle: &BundleId) -> AssetIdentity {
    match bundle {
        BundleId::File(path) => AssetIdentity::File(path.clone()),
        BundleId::Builtin { manifest, .. } => AssetIdentity::Embedded {
            bundle: bundle.clone(),
            path: manifest.clone(),
        },
    }
}

fn render_content(
    graph: &ImportGraph<'_>,
    prompt: &EffectivePrompt,
    context: &Value,
) -> Result<(String, Vec<TemplateSource>)> {
    let origin = prompt
        .content
        .origins
        .last()
        .expect("effective prompt has a content origin");
    let field: Vec<_> = origin.field.iter().map(String::as_str).collect();
    let (bundle, name, text, identity) = match &prompt.content.value {
        PromptContent::Inline(text) => (
            &origin.bundle,
            format!("{}#inline", origin.field.join(".")),
            Cow::Borrowed(text.as_str()),
            inline_identity(&origin.bundle),
        ),
        PromptContent::File { path, owner } => {
            let asset = graph
                .read_asset(owner, path, &field)
                .map_err(|error| Error::new(Code::ConfigInvalid, error.to_string()))?;
            (owner, path.clone(), Cow::Owned(asset.text), asset.identity)
        }
    };
    let sources = Arc::new(Mutex::new(vec![TemplateSource {
        bundle: bundle.clone(),
        name: name.clone(),
        identity: Some(identity),
    }]));
    let mut env = Environment::new();
    env.set_undefined_behavior(UndefinedBehavior::Strict);
    env.set_auto_escape_callback(|_| minijinja::AutoEscape::None);
    let loader = graph.asset_loader(bundle, &field);
    let loaded_sources = sources.clone();
    let owner = bundle.clone();
    env.set_loader(move |name| {
        let asset = loader(name).map_err(|error| {
            minijinja::Error::new(minijinja::ErrorKind::InvalidOperation, error.to_string())
        })?;
        loaded_sources.lock().unwrap().push(TemplateSource {
            bundle: owner.clone(),
            name: name.to_owned(),
            identity: Some(asset.identity),
        });
        Ok(Some(minijinja::TemplateSource::new(asset.text)))
    });
    let template = env
        .template_from_named_str(&name, &text)
        .map_err(|error| template_error(&name, &error))?;
    let rendered = template
        .render(minijinja::value::Serde(context))
        .map_err(|error| template_error(&name, &error))?;
    let sources = std::mem::take(&mut *sources.lock().unwrap());
    Ok((rendered, sources))
}

fn template_error(name: &str, error: &minijinja::Error) -> Error {
    let mut message = format!("template {name}: {error}");
    let mut source = std::error::Error::source(error);
    while let Some(error) = source {
        message.push_str(": ");
        message.push_str(&error.to_string());
        source = error.source();
    }
    Error::new(Code::ConfigInvalid, message)
}
