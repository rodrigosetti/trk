//! Regenerate docs/schema/config-v2.schema.json from the Rust authoring model.
fn main() -> serde_json::Result<()> {
    println!(
        "{}",
        serde_json::to_string_pretty(&trk_core::config_v2::schema())?
    );
    Ok(())
}
