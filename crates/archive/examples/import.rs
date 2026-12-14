//! Import an old archive into a new state directory. Only counts are printed.
use anyhow::{Context, Result};
use std::path::PathBuf;
fn main() -> Result<()> {
    let mut args = std::env::args_os().skip(1).map(PathBuf::from);
    let data = args
        .next()
        .context("Provide an empty Modleaf data directory")?;
    let state = leaf_archive::State::new(&dirs::home_dir().context("No home directory")?, &data)?;
    let root = args.next().unwrap_or_else(|| state.legacy());
    let report = state.import(&root, args.next().as_deref())?;
    println!("{}", serde_json::to_string_pretty(&report)?);
    for p in state.settings()?.profiles {
        println!(
            "{} records, {}.",
            state.rows(&p.target)?.len(),
            p.backend.label()
        );
    }
    Ok(())
}
