//! Explicit embedded bundle registration and manifest-local asset reads.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::LazyLock;

use sha2::{Digest, Sha256};

include!(concat!(env!("OUT_DIR"), "/standard.rs"));

/// Canonical filesystem identity or a versioned embedded manifest origin.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, serde::Deserialize, serde::Serialize)]
pub enum BundleId {
    File(PathBuf),
    Builtin {
        identifier: String,
        version: String,
        binary: String,
        manifest: PathBuf,
    },
}

#[derive(Clone, Debug)]
pub enum ResourceContext {
    /// The declaring manifest's canonical absolute path.
    File { manifest: PathBuf },
    /// A manifest path relative to the registered embedded tree's root.
    Embedded {
        identifier: String,
        manifest: PathBuf,
    },
}

/// An explicitly registered tree, suitable for files supplied by `include_str!`.
/// `identifier` is the exact bundle API identifier, such as `builtin:standard@1`;
/// `version` identifies bundle content or release; `binary` identifies the
/// installed binary release that supplied it.
#[derive(Clone, Debug)]
pub struct EmbeddedBundle {
    pub identifier: String,
    pub version: String,
    pub binary: String,
    pub manifest: PathBuf,
    pub files: BTreeMap<PathBuf, String>,
}

impl EmbeddedBundle {
    #[must_use]
    pub fn identity(&self) -> BundleId {
        BundleId::Builtin {
            identifier: self.identifier.clone(),
            version: self.version.clone(),
            binary: self.binary.clone(),
            manifest: self.manifest.clone(),
        }
    }

    /// Reads a tree-root-relative path, without consulting the filesystem.
    ///
    /// # Errors
    /// Returns an error if the bundle has no file at this path.
    pub fn text(&self, path: &Path) -> Result<&str, String> {
        let spelling = path
            .to_str()
            .ok_or_else(|| "embedded path must be valid UTF-8".to_owned())?;
        validate_spelling(spelling)?;
        let normalized = if path
            .components()
            .any(|part| matches!(part, Component::CurDir | Component::ParentDir))
        {
            Some(tree_path(Path::new(""), path)?)
        } else {
            None
        };
        let path = normalized.as_deref().unwrap_or(path);
        self.files.get(path).map(String::as_str).ok_or_else(|| {
            format!(
                "embedded bundle {:?} has no file {:?}",
                self.identifier,
                path.display()
            )
        })
    }
}

pub trait ResourceProvider: Sync {
    fn bundle(&self, identifier: &str) -> Option<&EmbeddedBundle>;
}

/// The standard bundle shipped with this binary, independent of the filesystem.
/// Only the exact supported API identifier `builtin:standard@1` is available.
#[derive(Clone, Copy, Debug, Default)]
pub struct BuiltinResources;

static STANDARD_BUNDLE: LazyLock<EmbeddedBundle> =
    LazyLock::new(|| standard_bundle(Release::Current));

/// The standard tree used by sessions recorded before provider resolution.
pub struct Standard330Resources;

impl ResourceProvider for Standard330Resources {
    fn bundle(&self, identifier: &str) -> Option<&EmbeddedBundle> {
        static PRIOR: LazyLock<EmbeddedBundle> = LazyLock::new(|| standard_bundle(Release::V330));
        (identifier == "builtin:standard@1").then(|| &*PRIOR)
    }
}

/// Resolve only previously recorded gates and sessions against the standard
/// tree shipped before the additive blockers-satisfied workflow change.
pub struct Standard300Resources;

impl ResourceProvider for Standard300Resources {
    fn bundle(&self, identifier: &str) -> Option<&EmbeddedBundle> {
        static PRIOR: LazyLock<EmbeddedBundle> = LazyLock::new(|| standard_bundle(Release::V300));
        (identifier == "builtin:standard@1").then(|| &*PRIOR)
    }
}

/// Reproduce the pre-lock tree for revalidation only. Hash every byte of the
/// resulting tree normally: a change to any other policy or artifact still
/// revokes the old identity. Never use this provider to accept new waits.
pub struct PreLockResources;

impl ResourceProvider for PreLockResources {
    fn bundle(&self, identifier: &str) -> Option<&EmbeddedBundle> {
        static PRIOR: LazyLock<EmbeddedBundle> =
            LazyLock::new(|| standard_bundle(Release::PreLock));
        (identifier == "builtin:standard@1").then(|| &*PRIOR)
    }
}

#[derive(Clone, Copy)]
enum Release {
    Current,
    V330,
    V300,
    PreLock,
}

// Undo only the additive declarations. All other bytes (including executables)
// still contribute to the digest, so changed artifacts cannot inherit old pins.
fn before_blockers(path: &str, text: &str) -> String {
    match path {
        "bundle.toml" => text.replace(
            "blockers-satisfied = \"gates.gates.blockers-satisfied\"\n",
            "",
        ),
        "workflows.toml" => text.replace(", \"gates.gates.blockers-satisfied\"", ""),
        "gates.toml" => {
            let mut prior = text.replace("blockers-satisfied = \"gates.blockers_satisfied\"\n", "");
            if let Some(start) = prior.find("[gates.blockers_satisfied]\n")
                && let Some(end) = prior[start..].find("\n[")
            {
                prior.replace_range(start..=start + end, "");
            }
            prior
        }
        _ => text.to_owned(),
    }
}

// Only the files replaced since 3.3.0 are archived. All predecessor trees
// start with those exact bytes, including the executable and its declaration.
fn prior_text(path: &str, current: &'static str) -> &'static str {
    STANDARD_330_OVERRIDES
        .iter()
        .find_map(|&(name, text)| (name == path).then_some(text))
        .unwrap_or(current)
}

fn standard_bundle(release: Release) -> EmbeddedBundle {
    let mut files = BTreeMap::new();
    let mut digest = Sha256::new();
    digest.update(b"trk builtin:standard@1\0");
    for &(path, text) in STANDARD_TREE {
        let text = match release {
            Release::Current => text.to_owned(),
            Release::V330 => prior_text(path, text).to_owned(),
            Release::PreLock if path == "gates.toml" => {
                before_blockers(path, prior_text(path, text))
                    .split_inclusive('\n')
                    .filter(|line| !line.starts_with("locks = ") && !line.starts_with("pool = "))
                    .collect()
            }
            Release::V300 | Release::PreLock => before_blockers(path, prior_text(path, text)),
        };
        // Length-prefix both fields so file boundaries cannot alias the digest.
        digest.update((path.len() as u64).to_le_bytes());
        digest.update(path.as_bytes());
        digest.update((text.len() as u64).to_le_bytes());
        digest.update(text.as_bytes());
        files.insert(PathBuf::from(path), text);
    }
    let mut version = String::with_capacity("sha256:".len() + 64);
    version.push_str("sha256:");
    data_encoding::HEXLOWER.encode_append(&digest.finalize(), &mut version);
    EmbeddedBundle {
        identifier: "builtin:standard@1".to_owned(),
        version,
        binary: match release {
            Release::Current => concat!("trk/", env!("CARGO_PKG_VERSION")),
            Release::V330 => "trk/3.3.0",
            Release::V300 | Release::PreLock => "trk/3.0.0",
        }
        .to_owned(),
        manifest: PathBuf::from("bundle.toml"),
        files,
    }
}

impl ResourceProvider for BuiltinResources {
    fn bundle(&self, identifier: &str) -> Option<&EmbeddedBundle> {
        match identifier {
            "builtin:standard@1" => Some(&STANDARD_BUNDLE),
            _ => None,
        }
    }
}

/// Select executable bytes by the exact embedded identity resolved from the
/// catalog. Do not silently substitute the installed release for an older pin.
#[must_use]
pub fn standard_provider(origin: &BundleId) -> Option<&'static dyn ResourceProvider> {
    let BundleId::Builtin {
        identifier,
        version,
        binary,
        ..
    } = origin
    else {
        return None;
    };
    let providers: [&dyn ResourceProvider; 4] = [
        &BuiltinResources,
        &Standard330Resources,
        &Standard300Resources,
        &PreLockResources,
    ];
    providers.into_iter().find(|provider| {
        provider
            .bundle(identifier)
            .is_some_and(|bundle| &bundle.version == version && &bundle.binary == binary)
    })
}

impl ResourceProvider for BTreeMap<String, EmbeddedBundle> {
    fn bundle(&self, identifier: &str) -> Option<&EmbeddedBundle> {
        self.get(identifier)
    }
}

impl ResourceProvider for () {
    fn bundle(&self, _: &str) -> Option<&EmbeddedBundle> {
        None
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, serde::Serialize)]
pub enum AssetIdentity {
    File(PathBuf),
    Embedded { bundle: BundleId, path: PathBuf },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Asset {
    pub identity: AssetIdentity,
    pub text: String,
}

/// Reads a prompt/include relative to its declaring manifest, never to another
/// included file or to an ambient project, user directory, or working directory.
///
/// # Errors
/// Rejects invalid paths, escapes from the manifest root and unreadable resources.
pub fn read_asset(
    context: &ResourceContext,
    provider: &dyn ResourceProvider,
    spelling: &str,
) -> Result<Asset, String> {
    match context {
        ResourceContext::File { manifest } => {
            validate_spelling(spelling)?;
            let mut depth = 0usize;
            for component in Path::new(spelling).components() {
                match component {
                    Component::Normal(_) => depth += 1,
                    Component::ParentDir => {
                        depth = depth.checked_sub(1).ok_or_else(|| {
                            format!("resource path {spelling:?} escapes manifest root")
                        })?;
                    }
                    _ => {}
                }
            }
            let root = manifest.parent().ok_or_else(|| {
                format!("manifest {} has no parent directory", manifest.display())
            })?;
            let path = root.join(spelling);
            let canonical = fs::canonicalize(&path)
                .map_err(|error| format!("cannot resolve asset {}: {error}", path.display()))?;
            if !canonical.starts_with(root) {
                return Err(format!(
                    "asset {spelling:?} escapes manifest root {} through a symlink",
                    root.display()
                ));
            }
            let text = fs::read_to_string(&canonical)
                .map_err(|error| format!("cannot read asset {}: {error}", canonical.display()))?;
            Ok(Asset {
                identity: AssetIdentity::File(canonical),
                text,
            })
        }
        ResourceContext::Embedded {
            identifier,
            manifest,
        } => {
            let bundle = provider
                .bundle(identifier)
                .ok_or_else(|| format!("embedded bundle {identifier:?} is not registered"))?;
            let path = embedded_path(manifest, spelling)?;
            let text = bundle.text(&path)?.to_owned();
            Ok(Asset {
                identity: AssetIdentity::Embedded {
                    bundle: bundle.identity(),
                    path,
                },
                text,
            })
        }
    }
}

/// Resolves an embedded import or asset against its declaring manifest's parent.
/// Parent components may traverse the registered tree, but never escape it.
///
/// # Errors
/// Rejects invalid spellings or traversal outside the embedded bundle.
pub fn embedded_path(manifest: &Path, spelling: &str) -> Result<PathBuf, String> {
    validate_spelling(spelling)?;
    tree_path(
        manifest.parent().unwrap_or_else(|| Path::new("")),
        Path::new(spelling),
    )
}

fn validate_spelling(spelling: &str) -> Result<(), String> {
    if spelling.is_empty()
        || spelling
            .chars()
            .any(|c| c.is_control() || ":~$*?[]{}`\\".contains(c))
    {
        return Err(format!(
            "expected an explicit relative path without expansion syntax, got {spelling:?}"
        ));
    }
    if Path::new(spelling).is_absolute() {
        return Err(format!("absolute resource path is forbidden: {spelling:?}"));
    }
    Ok(())
}

fn tree_path(base: &Path, path: &Path) -> Result<PathBuf, String> {
    let mut normalized = PathBuf::new();
    for component in base.components().chain(path.components()) {
        match component {
            Component::Normal(part) => normalized.push(part),
            Component::CurDir => {}
            Component::ParentDir => {
                if !normalized.pop() {
                    return Err(format!(
                        "resource path {} escapes bundle root",
                        path.display()
                    ));
                }
            }
            Component::RootDir | Component::Prefix(_) => {
                return Err(format!(
                    "resource path {} must be relative to the bundle root",
                    path.display()
                ));
            }
        }
    }
    Ok(normalized)
}
