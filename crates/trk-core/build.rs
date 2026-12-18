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

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let root =
        PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").ok_or("missing CARGO_MANIFEST_DIR")?)
            .join("../../bundles/standard")
            .canonicalize()?;
    println!("cargo:rerun-if-changed={}", root.display());
    let mut files = Vec::new();
    collect(&root, &mut files)?;
    files.sort();
    let mut source = String::from("const STANDARD_TREE: &[(&str, &str)] = &[\n");
    for path in files {
        let relative = path
            .strip_prefix(&root)?
            .to_str()
            .ok_or("non-UTF-8 standard bundle path")?;
        let absolute = path.to_str().ok_or("non-UTF-8 standard bundle root")?;
        writeln!(source, "    ({relative:?}, include_str!({absolute:?})),")?;
    }
    source.push_str("];\n");
    let out = std::env::var_os("OUT_DIR").ok_or("missing OUT_DIR")?;
    std::fs::write(Path::new(&out).join("standard.rs"), source)?;
    Ok(())
}
