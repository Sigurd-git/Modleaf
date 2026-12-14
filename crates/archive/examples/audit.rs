//! Print counts only. This does not open any objects or archived content.
fn main() -> anyhow::Result<()> {
    let root = std::env::args_os()
        .nth(1)
        .ok_or_else(|| anyhow::anyhow!("Pass the AttachmentArchive directory"))?;
    let report = leaf_archive::audit(std::path::Path::new(&root))?;
    println!("{}", serde_json::to_string_pretty(&report)?);
    anyhow::ensure!(report.invalid == 0, "清单存在错误");
    Ok(())
}
