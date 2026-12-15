use std::ffi::OsStr;
use std::fs::File;
use std::io::{Read, Write};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};
use modleaf_sdk::{API, Action, LIMIT, Manifest, Request, Response, valid_id};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tempfile::{Builder, TempDir};

use crate::Installed;
use crate::fs::{Dir, input_file, read_limit};
use crate::process;

const STATE: &str = "installation.json";
const MANIFEST: &str = "modleaf.json";
const PROGRAM: &str = "program";
const STATE_MAX: usize = 4096;
const MANIFEST_MAX: usize = 64 * 1024;
const PROGRAM_MAX: u64 = 128 * 1024 * 1024;
const INSTALL_STATE_VERSION: u8 = 1;
const PLUGIN_CAPACITY: usize = 256;

fn response_text(output: &[u8], id: &str, action: &str) -> Result<String> {
    ensure!(
        output.len() <= LIMIT,
        "plug-in output exceeded the protocol limit"
    );
    // Keep untrusted stdout out of diagnostics, including unexpected field names.
    let result: Response = serde_json::from_slice(output)
        .map_err(|_| anyhow::anyhow!("malformed plug-in response"))?;
    ensure!(
        result.api == API && result.plugin == id && result.action == action,
        "plug-in returned an unexpected protocol response"
    );
    ensure!(result.ok, "plug-in rejected the input");
    Ok(result.text)
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct State {
    version: u8,
    enabled: bool,
    sha256: String,
    manifest_sha256: String,
}

impl State {
    fn new(sha256: String, manifest_sha256: String) -> Self {
        Self {
            version: INSTALL_STATE_VERSION,
            enabled: true,
            sha256,
            manifest_sha256,
        }
    }
    fn check(&self) -> Result<()> {
        fn hash(value: &str) -> bool {
            value.len() == 64
                && value
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        }
        ensure!(
            self.version == INSTALL_STATE_VERSION
                && hash(&self.sha256)
                && hash(&self.manifest_sha256),
            "malformed local plug-in installation metadata"
        );
        Ok(())
    }
}

fn file_name(value: &str) -> &OsStr {
    OsStr::new(value)
}

fn external_id(id: &str) -> bool {
    let normalized = id.to_ascii_lowercase();
    valid_id(id) && normalized != "org.modleaf" && !normalized.starts_with("org.modleaf.")
}

fn manifest(bytes: &[u8]) -> Result<Manifest> {
    let m: Manifest = serde_json::from_slice(bytes).context("malformed plug-in manifest")?;
    m.validate().map_err(anyhow::Error::msg)?;
    ensure!(external_id(&m.id), "plug-in ID is invalid or reserved");
    Ok(m)
}

fn sha(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn confirms_native(magic: [u8; 4]) -> bool {
    #[cfg(target_os = "macos")]
    {
        matches!(
            magic,
            [0xfe, 0xed, 0xfa, 0xcf]
                | [0xcf, 0xfa, 0xed, 0xfe]
                | [0xca, 0xfe, 0xba, 0xbe]
                | [0xbe, 0xba, 0xfe, 0xca]
                | [0xca, 0xfe, 0xba, 0xbf]
                | [0xbf, 0xba, 0xfe, 0xca]
        )
    }
    #[cfg(target_os = "linux")]
    {
        magic == *b"\x7fELF"
    }
}

fn copy_program(mut source: File, mut target: File) -> Result<String> {
    let meta = source.metadata()?;
    ensure!(
        meta.mode() & 0o111 != 0,
        "plug-in program is not executable"
    );
    ensure!(
        (4..=PROGRAM_MAX).contains(&meta.len()),
        "plug-in executable exceeds its size limit"
    );
    let mut magic = [0_u8; 4];
    source.read_exact(&mut magic)?;
    ensure!(
        confirms_native(magic),
        "plug-ins must be native executables for this platform"
    );
    let mut hash = Sha256::new();
    hash.update(magic);
    target.write_all(&magic)?;
    let mut limited = source.take(PROGRAM_MAX - magic.len() as u64 + 1);
    let mut buffer = [0_u8; 32 * 1024];
    loop {
        let count = limited.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        ensure!(
            limited.limit() != 0,
            "plug-in executable exceeds its size limit"
        );
        hash.update(&buffer[..count]);
        target.write_all(&buffer[..count])?;
    }
    target.set_permissions(std::fs::Permissions::from_mode(0o500))?;
    target.sync_all()?;
    Ok(format!("{:x}", hash.finalize()))
}

fn private_stage(parent: &Dir, prefix: &str) -> Result<(TempDir, Dir)> {
    let temp = Builder::new()
        .prefix(prefix)
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir_in(&parent.path)?;
    let name = temp
        .path()
        .file_name()
        .context("missing temporary directory name")?;
    let directory = parent.dir(name)?;
    directory.private()?;
    Ok((temp, directory))
}

/// Runtime for plug-ins in a user's existing application data directory.
pub struct Runtime {
    data: PathBuf,
}

impl Runtime {
    pub fn new(data: &Path) -> Self {
        Self {
            data: data.to_owned(),
        }
    }

    fn acquire(&self) -> Result<(Dir, File)> {
        let root = Dir::open(&self.data).context("could not open application data directory")?;
        let plugins = root.ensure_private_dir(file_name("plugins"))?;
        let lock = plugins.lock()?;
        Ok((plugins, lock))
    }

    fn load(plugins: &Dir, id: &str) -> Result<(Dir, Manifest, State)> {
        ensure!(external_id(id), "plug-in ID is invalid or reserved");
        let directory = plugins
            .dir(file_name(id))
            .context("plug-in is not installed")?;
        directory.private()?;
        let state_file = directory.regular(file_name(STATE), true)?;
        let m_file = directory.regular(file_name(MANIFEST), true)?;
        let state: State = serde_json::from_slice(&read_limit(&state_file, STATE_MAX)?)
            .context("malformed local plug-in installation metadata")?;
        state.check()?;
        let manifest_bytes = read_limit(&m_file, MANIFEST_MAX)?;
        ensure!(
            sha(&manifest_bytes) == state.manifest_sha256,
            "installed plug-in manifest was changed"
        );
        let m = manifest(&manifest_bytes)?;
        ensure!(
            m.id == id,
            "installed plug-in ID does not match its manifest"
        );
        Ok((directory, m, state))
    }

    /// List external plug-ins without executing them.
    pub fn list(&self) -> Result<Vec<Installed>> {
        let (plugins, _lock) = self.acquire()?;
        let mut names = plugins.names()?;
        names.sort_unstable();
        let mut result = Vec::new();
        for name in names {
            if let Some(id) = name.to_str().filter(|id| external_id(id)) {
                let (directory, manifest, state) = Self::load(&plugins, id)?;
                let _ = directory.regular(file_name(PROGRAM), true)?;
                result.push(Installed {
                    manifest,
                    enabled: state.enabled,
                    sha256: state.sha256,
                });
            }
        }
        Ok(result)
    }

    /// Copy explicitly selected artifacts into a new private installation.
    /// Existing registries and installed IDs are left unchanged on conflict.
    pub fn install(&self, manifest_path: &Path, executable: &Path) -> Result<Installed> {
        self.install_checked(manifest_path, executable, None)
    }

    /// Require the exact manifest and program digest the user reviewed.
    /// Check the staged copy while still under the registry lock.
    pub fn install_checked(
        &self,
        manifest_path: &Path,
        executable: &Path,
        reviewed: Option<(&Manifest, &str)>,
    ) -> Result<Installed> {
        let original = read_limit(&input_file(manifest_path)?, MANIFEST_MAX)?;
        let m = manifest(&original)?;
        let source = input_file(executable)?;
        let (plugins, _lock) = self.acquire()?;
        let names = plugins.names()?;
        ensure!(
            !names
                .iter()
                .filter_map(|s| s.to_str())
                .any(|id| id.eq_ignore_ascii_case(&m.id)),
            "a conflicting plug-in ID is already installed"
        );
        ensure!(
            names
                .iter()
                .filter_map(|s| s.to_str())
                .filter(|id| external_id(id))
                .count()
                < PLUGIN_CAPACITY,
            "too many installed plug-ins"
        );
        let (temp, stage) = private_stage(&plugins, ".install-")?;
        stage.write(file_name(MANIFEST), &original, 0o600)?;
        let binary_sha = copy_program(source, stage.create(file_name(PROGRAM), 0o600)?)?;
        if let Some((expected, digest)) = reviewed {
            ensure!(
                m == *expected && binary_sha == digest,
                "plug-in changed since review, please check it again"
            );
        }
        let state = State::new(binary_sha.clone(), sha(&original));
        stage.write(file_name(STATE), &serde_json::to_vec(&state)?, 0o600)?;
        plugins.rename(
            temp.path().file_name().context("missing staging name")?,
            file_name(&m.id),
            true,
        )?;
        Ok(Installed {
            manifest: m,
            enabled: state.enabled,
            sha256: binary_sha,
        })
    }

    /// Change eligibility for manual execution without touching the program.
    pub fn set_enabled(&self, id: &str, enabled: bool) -> Result<()> {
        let (plugins, _lock) = self.acquire()?;
        let (directory, _, mut state) = Self::load(&plugins, id)?;
        if state.enabled != enabled {
            state.enabled = enabled;
            let mut temp = Builder::new()
                .prefix(".metadata-")
                .tempfile_in(&directory.path)?;
            temp.write_all(&serde_json::to_vec(&state)?)?;
            temp.as_file().sync_all()?;
            directory.rename(
                temp.path()
                    .file_name()
                    .context("missing temporary metadata name")?,
                file_name(STATE),
                false,
            )?;
        }
        Ok(())
    }

    /// Run the user's explicitly chosen action with only the provided text.
    pub fn run(&self, id: &str, action: &str, input: &str) -> Result<String> {
        ensure!(
            input.len() <= LIMIT && valid_id(action),
            "invalid or oversized plug-in request"
        );
        let (plugins, lock) = self.acquire()?;
        let (directory, m, state) = Self::load(&plugins, id)?;
        ensure!(state.enabled, "plug-in is disabled");
        ensure!(
            m.actions.iter().any(|item| item.id == action),
            "plug-in action is not declared"
        );
        let request = serde_json::to_vec(&Request {
            api: API,
            plugin: m.id,
            target: m.target,
            action: action.to_owned(),
            input: input.to_owned(),
        })?;
        ensure!(
            request.len() <= LIMIT,
            "serialized plug-in request exceeds the protocol limit"
        );
        let (temp, scratch) = private_stage(&plugins, ".run-")?;
        let binary = directory.regular(file_name(PROGRAM), true)?;
        let staged = scratch.create(file_name(PROGRAM), 0o600)?;
        let digest = copy_program(binary, staged)?;
        ensure!(
            digest == state.sha256,
            "installed plug-in executable was changed"
        );
        drop(lock);

        let output = process::execute(&scratch.path.join(PROGRAM), &scratch.path, &request)?;
        drop(temp);
        response_text(&output, id, action)
    }

    /// Remove only the three known files of an installation and its empty
    /// directory. Unexpected files leave the installation untouched.
    pub fn uninstall(&self, id: &str) -> Result<()> {
        ensure!(external_id(id), "plug-in ID is invalid or reserved");
        let (plugins, _lock) = self.acquire()?;
        let directory = plugins
            .dir(file_name(id))
            .context("plug-in is not installed")?;
        directory.private()?;
        let names = directory.names()?;
        let managed = [STATE, MANIFEST, PROGRAM];
        ensure!(
            names.len() == managed.len()
                && managed
                    .iter()
                    .all(|item| names.iter().any(|name| name == item)),
            "plug-in installation contains unexpected or missing files"
        );
        for name in managed {
            let _ = directory.regular(file_name(name), true)?;
        }
        // The ID retains its exact spelling on both case-sensitive and
        // case-insensitive volumes. A variant must not remove another entry.
        ensure!(
            plugins.names()?.iter().any(|entry| entry == id),
            "use the exact installed plug-in ID"
        );
        for name in managed.into_iter().rev() {
            directory.remove(file_name(name), false)?;
        }
        plugins.remove(file_name(id), true)
    }
}

/// Create a fresh self-contained Rust starter project at a new destination.
pub fn scaffold(directory: &Path, id: &str, target: &str) -> Result<()> {
    ensure!(
        external_id(id) && valid_id(target),
        "invalid plug-in or target ID"
    );
    let name = directory
        .file_name()
        .context("a new project directory is required")?;
    let parent = Dir::open(
        directory
            .parent()
            .context("missing project directory parent")?,
    )?;
    let (temp, stage) = private_stage(&parent, ".modleaf-scaffold-")?;
    let m = Manifest {
        api: API,
        id: id.to_owned(),
        name: "Local Text Tools".to_owned(),
        version: "1.0.0".to_owned(),
        target: target.to_owned(),
        description: "整理输入的文本，合并连续空行或删除重复行。".to_owned(),
        actions: vec![
            Action {
                id: "compact".to_owned(),
                label: "合并空行".to_owned(),
            },
            Action {
                id: "unique".to_owned(),
                label: "按行去重".to_owned(),
            },
        ],
    };
    stage.write(file_name(MANIFEST), &serde_json::to_vec_pretty(&m)?, 0o600)?;
    stage.write(file_name("Cargo.toml"), EXAMPLE_CARGO.as_bytes(), 0o600)?;
    stage.write(file_name("README.md"), EXAMPLE_README.as_bytes(), 0o600)?;
    let src = stage.ensure_private_dir(file_name("src"))?;
    src.write(file_name("main.rs"), EXAMPLE_SOURCE.as_bytes(), 0o600)?;
    let sdk = stage.ensure_private_dir(file_name("sdk"))?;
    let sdk_src = sdk.ensure_private_dir(file_name("src"))?;
    sdk.write(file_name("Cargo.toml"), SDK_CARGO.as_bytes(), 0o600)?;
    sdk.write(file_name("LICENSE"), SDK_LICENSE.as_bytes(), 0o600)?;
    sdk_src.write(
        file_name("lib.rs"),
        SDK_SOURCE
            .split_once("#[cfg(test)]")
            .map_or(SDK_SOURCE, |(public, _)| public)
            .as_bytes(),
        0o600,
    )?;
    parent.rename(
        temp.path()
            .file_name()
            .context("missing project staging name")?,
        name,
        true,
    )?;
    Ok(())
}

const EXAMPLE_SOURCE: &str = include_str!("../../../examples/text-utils/src/main.rs");
const SDK_SOURCE: &str = include_str!("../../sdk/src/lib.rs");
const SDK_CARGO: &str = include_str!("../../sdk/Cargo.toml");
const SDK_LICENSE: &str = include_str!("../../../LICENSE");
const EXAMPLE_CARGO: &str = r#"[package]
name = "modleaf-local-plugin"
version = "1.0.0"
edition = "2024"
publish = false

[workspace]

[dependencies]
modleaf-sdk = { path = "sdk" }
"#;
const EXAMPLE_README: &str = "# Modleaf local plug-in

From this folder run `cargo build --release`. When dependencies are cached,
you can add `--offline`. In Modleaf open 开发工具 → 安装本地插件 and select
`modleaf.json` and `target/release/modleaf-local-plugin`.
Review the manifest, program and fingerprint before installation.
The two actions transform only the text supplied for that invocation.
";

#[cfg(test)]
mod tests {
    use super::response_text;

    #[test]
    fn rejects_wrong_or_extra_protocol_responses() {
        let good = br#"{"api":1,"plugin":"fixture.id","action":"sample","ok":true,"text":"ok"}"#;
        assert_eq!(response_text(good, "fixture.id", "sample").unwrap(), "ok");
        assert!(response_text(good, "different", "sample").is_err());
        assert!(response_text(good, "fixture.id", "different").is_err());
        for invalid in [
            r#"{"api":2,"plugin":"fixture.id","action":"sample","ok":true,"text":"ok"}"#,
            r#"{"api":1,"plugin":"fixture.id","action":"sample","ok":false,"text":"bad"}"#,
            r#"{"api":1,"plugin":"fixture.id","action":"sample","ok":true,"text":"ok","extra":"bad"}"#,
            r#"{"api":1,"plugin":"fixture.id","plugin":"fixture.id","action":"sample","ok":true,"text":"ok"}"#,
            r#"{"api":1,"plugin":"fixture.id","action":"sample","ok":true,"text":"ok"} extra"#,
        ] {
            assert!(response_text(invalid.as_bytes(), "fixture.id", "sample").is_err());
        }
    }
}
