mod association;
mod cli;
#[cfg(feature = "desktop")]
mod desktop;
mod watcher;
use anyhow::{Context, Result};
use clap::Parser;
use leaf_archive::{Profile, Settings, State};
use zeroize::Zeroizing;

fn stored_secret(s: &Settings, p: &Profile) -> Result<Zeroizing<String>> {
    if !p.backend.direct() {
        return Ok(Zeroizing::new(String::new()));
    }
    if s.remembered.contains(&p.target) {
        return modleaf_platform::credential(&p.target);
    }
    Ok(Zeroizing::new(String::new()))
}
fn secret(s: &Settings, p: &Profile) -> Result<Zeroizing<String>> {
    if p.backend.direct() && !s.remembered.contains(&p.target) {
        return Ok(Zeroizing::new(
            std::env::var("MODLEAF_PASSWORD").unwrap_or_default(),
        ));
    }
    stored_secret(s, p)
}
fn main() -> Result<()> {
    let args = cli::Args::parse();
    let home = dirs::home_dir().context("无法定位用户目录")?;
    let base = args
        .data_dir
        .clone()
        .unwrap_or_else(|| home.join("Library/Application Support/Modleaf"));
    let path = if base.is_absolute() {
        base
    } else {
        std::env::current_dir()?.join(base)
    };
    let state = State::new(&home, &path)?;
    if let Some(command) = args.command {
        return cli::run(&state, args.profile.as_deref(), command);
    }
    #[cfg(feature = "desktop")]
    return desktop::run(state);
    #[cfg(not(feature = "desktop"))]
    anyhow::bail!("当前为命令行构建，可用 --help 查看命令")
}
