//! Fingerprint only explicitly referenced configuration files. In particular, do
//! not call gate admission: that would materialize executable bundle artifacts.
use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::path::Path;

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use toml_edit::DocumentMut;
use trk_core::config_v2::Prompt;
use trk_core::config_v2::gates::GateHandler;
use trk_core::config_v2::graph::{BundleId, GraphError, ImportGraph};
use trk_core::config_v2::resources::{AssetIdentity, BuiltinResources};

pub(super) type Graph = ImportGraph<'static>;

pub(super) fn digest(bytes: &[u8]) -> String {
    data_encoding::HEXLOWER.encode(&Sha256::digest(bytes))
}

pub(super) fn resources(report: &Value) -> impl Iterator<Item = &Value> {
    report["resources"].as_array().into_iter().flatten()
}

// Embedded files are pinned by the reviewed graph and archived binary. Return
// just the real files, including transitive imports outside either tracker.
pub(super) fn files<'a>(
    reports: impl IntoIterator<Item = &'a Value>,
    blockers: &mut Vec<String>,
) -> Value {
    let mut files = BTreeMap::new();
    for report in reports {
        let manifests = report["graph"].as_array().into_iter().flatten();
        for asset in manifests.chain(resources(report)) {
            let Some(path) = asset["source"].as_str() else {
                blockers.push("missing source path in configuration inventory".into());
                continue;
            };
            if !Path::new(path).is_absolute() {
                continue;
            }
            let Some(hash) = asset["sha256"].as_str() else {
                blockers.push(format!("{path}: missing digest in configuration inventory"));
                continue;
            };
            if let Some(previous) = files.insert(path, hash)
                && previous != hash
            {
                blockers.push(format!(
                    "{path}: configuration changed during inspection; refresh the plan"
                ));
            }
        }
    }
    json!(files)
}

pub(super) fn owner(id: &BundleId) -> String {
    match id {
        BundleId::File(file) => file.display().to_string(),
        BundleId::Builtin {
            identifier,
            manifest,
            ..
        } => format!("{identifier}/{}", manifest.display()),
    }
}

pub(super) fn asset_path(id: &AssetIdentity) -> Option<String> {
    match id {
        AssetIdentity::File(file) => file.to_str().map(str::to_owned),
        AssetIdentity::Embedded {
            bundle: BundleId::Builtin { identifier, .. },
            path,
        } => Some(format!("{identifier}/{}", path.display())),
        AssetIdentity::Embedded {
            bundle: BundleId::File(_),
            ..
        } => unreachable!("embedded asset"),
    }
}

// Parser and template diagnostics can echo credentials or entire declarations.
// Preserve the location and the type of repair, not the offending value.
pub(super) fn problem(path: &Path, error: &GraphError, blockers: &mut Vec<String>) {
    let location = error.origin.as_ref().map_or_else(
        || path.display().to_string(),
        |origin| {
            let section = origin.field.first().map_or("manifest", String::as_str);
            format!(
                "{}:{}:{} ({section})",
                owner(&origin.bundle),
                origin.line,
                origin.column
            )
        },
    );
    blockers.push(format!("{location}: invalid or obsolete configuration; check schema = 2, explicit imports, resources, routes and defaults with a compatible trk before conversion"));
}

pub(super) fn load(
    path: &Path,
    legacy: bool,
    report: &mut Value,
    blockers: &mut Vec<String>,
) -> Option<Graph> {
    *report = json!({"path":path, "status":"invalid", "sha256":null, "graph":[], "resources":[]});
    match fs::symlink_metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            report["status"] = json!("absent");
            return None;
        }
        _ if !path.is_file() => {
            blockers.push(format!(
                "{}: restore a readable regular configuration file",
                path.display()
            ));
            return None;
        }
        _ => {}
    }
    let Ok(bytes) = fs::read(path) else {
        blockers.push(format!(
            "{}: cannot read configuration; restore access before conversion",
            path.display()
        ));
        return None;
    };
    report["sha256"] = json!(digest(&bytes));
    let Ok(mut text) = String::from_utf8(bytes) else {
        blockers.push(format!(
            "{}: configuration must be UTF-8 TOML",
            path.display()
        ));
        return None;
    };
    if legacy {
        let Ok(mut doc) = text.parse::<DocumentMut>() else {
            blockers.push(format!(
                "{}: repair invalid TOML before conversion",
                path.display()
            ));
            return None;
        };
        if doc.get("schema").and_then(toml_edit::Item::as_integer) != Some(2) {
            blockers.push(format!("{}: unsupported or unversioned configuration; convert to schema = 2 with a compatible trk", path.display()));
            return None;
        }
        // The retired prefix is the only exception to the current strict grammar.
        if let Some(prefix) = doc
            .get_mut("issues")
            .and_then(|item| item.as_table_like_mut())
            .and_then(|table| table.remove("prefix"))
        {
            if prefix.as_str().is_none() {
                blockers.push(format!(
                    "{}: review invalid legacy issues.prefix before removal",
                    path.display()
                ));
                return None;
            }
            report["remove"] = json!(["issues.prefix"]);
            text = doc.to_string();
        }
    }
    match Graph::from_text(path, &text, &BuiltinResources) {
        Ok(graph) => {
            if graph
                .bundles()
                .any(|(id, _)| matches!(id, BundleId::File(file) if file.to_str().is_none()))
            {
                blockers.push(format!(
                    "{}: manifest and import paths must be UTF-8 for archival",
                    path.display()
                ));
                return None;
            }
            report["status"] = json!("available");
            Some(graph)
        }
        Err(error) => {
            problem(path, &error, blockers);
            None
        }
    }
}

/// The path restrictions here are the same as at gate acceptance. Hash binaries
/// as bytes; never parse argv as a shell command or look for an executable on PATH.
fn executable(graph: &Graph, id: &BundleId, argv: &[String]) -> Option<(String, String)> {
    let spelling = argv.first()?;
    let path = Path::new(spelling);
    if path
        .components()
        .any(|c| c == std::path::Component::ParentDir)
        || !spelling.contains('/')
    {
        return None;
    }
    let file = if path.is_absolute() {
        path.canonicalize().ok()?
    } else if let BundleId::File(manifest) = id {
        let root = manifest.parent()?;
        let file = root.join(path).canonicalize().ok()?;
        if !file.starts_with(root) {
            return None;
        }
        file
    } else {
        let asset = graph.read_asset(id, spelling, &[]).ok()?;
        return Some((asset_path(&asset.identity)?, digest(asset.text.as_bytes())));
    };
    let meta = file.metadata().ok()?;
    if !meta.is_file() {
        return None;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if meta.permissions().mode() & 0o111 == 0 {
            return None;
        }
    }
    let mut input = fs::File::open(&file).ok()?;
    let mut hash = Sha256::new();
    let mut buffer = [0; 8192];
    loop {
        let n = input.read(&mut buffer).ok()?;
        if n == 0 {
            break;
        }
        hash.update(&buffer[..n]);
    }
    Some((
        file.to_str()?.into(),
        data_encoding::HEXLOWER.encode(&hash.finalize()),
    ))
}

pub(super) fn inspect(graph: &Graph, report: &mut Value, blockers: &mut Vec<String>) {
    let mut nodes = Vec::new();
    let mut resources = Vec::new();
    for (id, manifest) in graph.bundles() {
        let source = owner(id);
        let imports: BTreeMap<_, _> = graph
            .imports(id)
            .map(|hop| (&hop.alias, owner(&hop.target)))
            .collect();
        let hash = if id == &graph.root {
            report["sha256"].clone()
        } else {
            json!(digest(graph.source(id).as_bytes()))
        };
        nodes.push(json!({"source":source,"sha256":hash,"imports":imports}));
        for (name, prompt) in &manifest.prompts {
            let Prompt::File { path, .. } = prompt else {
                continue;
            };
            match graph.read_asset(id, path, &["prompts",name.as_str(),"path"]) {
                Ok(asset) => match asset_path(&asset.identity) {
                    Some(path) => resources.push(json!({"kind":"prompt", "owner":source, "name":name,
                        "source":path, "sha256":digest(asset.text.as_bytes())})),
                    None => blockers.push(format!("{source}: prompt paths must be UTF-8 for archival")),
                },
                Err(_) => blockers.push(format!("{source}: restore missing or unsafe prompt file {path:?} for prompts.{} relative to this manifest",name.as_str())),
            }
        }
        let mut record = |kind: &str, name: &str, argv: &[String]| {
            match executable(graph, id, argv) {
                Some((path, hash)) => resources.push(json!({"kind":kind, "name":name,"owner":source,"source":path,"sha256":hash})),
                None => blockers.push(format!("{source}: missing or unsafe {kind} for {name}; restore a regular executable at its explicit declared path")),
            }
        };
        for (name, gate) in &manifest.gates {
            if let Some(GateHandler::Executable { argv, brokers, .. }) = &gate.handler {
                record("handler", name.as_str(), argv);
                for broker in brokers.values() {
                    record("broker", name.as_str(), &broker.argv);
                }
            }
        }
        for (name, executor) in &manifest.gate_executors {
            record("executor", name.as_str(), &executor.argv);
        }
    }
    report["graph"] = Value::Array(nodes);
    report["resources"] = Value::Array(resources);
    for error in graph.inspect_exports().into_iter().filter_map(Result::err) {
        problem(Path::new(&owner(&graph.root)), &error, blockers);
    }
}
