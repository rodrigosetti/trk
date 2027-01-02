//! Embed standard bundle files without a hand-maintained file manifest.

use std::fmt::Write;
use std::path::{Path, PathBuf};

fn collect(dir: &Path, files: &mut Vec<PathBuf>) -> std::io::Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        if kind.is_dir() {
            collect(&entry.path(), files)?;
        } else if kind.is_file() {
            files.push(entry.path());
        } else {
            return Err(std::io::Error::other(format!(
                "embedded resources must be regular files or directories: {}",
                entry.path().display()
            )));
        }
    }
    Ok(())
}

fn embed(root: &Path, name: &str, source: &mut String) -> Result<(), Box<dyn std::error::Error>> {
    println!("cargo:rerun-if-changed={}", root.display());
    let mut files = Vec::new();
    collect(root, &mut files)?;
    files.sort();
    writeln!(source, "const {name}: &[(&str, &str)] = &[")?;
    for path in files {
        let relative = path
            .strip_prefix(root)?
            .to_str()
            .ok_or("non-UTF-8 standard bundle path")?;
        let absolute = path.to_str().ok_or("non-UTF-8 standard bundle root")?;
        writeln!(source, "    ({relative:?}, include_str!({absolute:?})),")?;
    }
    source.push_str("];\n");
    Ok(())
}

// Compile installation defaults from the packaged manifest, never from an
// import selected by the user or repository. NonZeroUsize checks the target's
// capacity range in the generated constant, including on cross-compiles.
fn pools(manifest: &toml::Table) -> Result<String, Box<dyn std::error::Error>> {
    let limits = manifest
        .get("queue")
        .and_then(|queue| queue.get("pools"))
        .and_then(toml::Value::as_table)
        .ok_or("missing standard [queue.pools]")?;
    let mut source = String::from("&[\n");
    for (name, value) in limits {
        let limit = value.as_integer().ok_or("expected integer pool capacity")?;
        writeln!(
            source,
            "({name:?}, NonZeroUsize::new({limit}).expect(\"positive pool capacity\")),"
        )?;
    }
    source.push(']');
    Ok(source)
}

fn presets(manifest: &toml::Table) -> Result<String, Box<dyn std::error::Error>> {
    let exports = manifest
        .get("exports")
        .and_then(|exports| exports.get("compositions"))
        .and_then(toml::Value::as_table)
        .ok_or("missing standard [exports.compositions]")?;
    let mut names: Vec<_> = exports.keys().collect();
    names.sort_unstable();
    Ok(format!("pub const PRESETS: &[&str] = &{names:?};\n"))
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let bundles =
        PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").ok_or("missing CARGO_MANIFEST_DIR")?)
            .join("../../bundles")
            .canonicalize()?;
    let root = bundles.join("standard");
    let mut source = String::new();
    embed(&root, "STANDARD_TREE", &mut source)?;
    embed(
        &bundles.join("standard-3.3.0"),
        "STANDARD_330_OVERRIDES",
        &mut source,
    )?;
    let out = PathBuf::from(std::env::var_os("OUT_DIR").ok_or("missing OUT_DIR")?);
    std::fs::write(out.join("standard.rs"), source)?;
    let manifest = std::fs::read_to_string(root.join("bundle.toml"))?.parse::<toml::Table>()?;
    std::fs::write(out.join("pools.rs"), pools(&manifest)?)?;
    std::fs::write(out.join("presets.rs"), presets(&manifest)?)?;
    Ok(())
}
