#![cfg(any(target_os = "macos", target_os = "linux"))]

use std::fs::{self, Permissions};
use std::io::Write;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::Command;

use modleaf_runtime::{Runtime, scaffold};
use tempfile::TempDir;

const PID: &str = "example.editor.fixture";
const TARGET: &str = "com.apple.TextEdit";

fn temp() -> (TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let canonical = dir.path().canonicalize().unwrap();
    (dir, canonical)
}

fn build(dir: &Path) -> PathBuf {
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let target = dir.join("build");
    let output = Command::new(cargo)
        .arg("build")
        .arg("--offline")
        .arg("--manifest-path")
        .arg(dir.join("Cargo.toml"))
        .arg("--target-dir")
        .arg(&target)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "scaffold build failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    target.join("debug/modleaf-local-plugin")
}

#[test]
fn generated_project_builds_and_runs_and_tampering_is_refused() {
    let (_temp, root) = temp();
    let source = root.join("source");
    let data = root.join("data");
    fs::create_dir(&data).unwrap();
    scaffold(&source, PID, TARGET).unwrap();
    assert!(scaffold(&source, "example.conflicting.id", TARGET).is_err());
    let m = source.join("modleaf.json");
    let binary = build(&source);
    let runtime = Runtime::new(&data);
    assert!(runtime.list().unwrap().is_empty());
    let installed = runtime.install(&m, &binary).unwrap();
    assert!(installed.enabled);
    assert_eq!(installed.manifest.id, PID);
    assert_eq!(installed.sha256.len(), 64);
    assert!(runtime.install(&m, &binary).is_err());
    assert_eq!(
        runtime
            .run(PID, "unique", "first\nsecond\nfirst\n")
            .unwrap(),
        "first\nsecond",
    );
    assert_eq!(
        runtime.run(PID, "compact", "first\n\n\nsecond\n").unwrap(),
        "first\n\nsecond",
    );
    assert!(runtime.run(PID, "not-declared", "first").is_err());
    assert!(
        runtime
            .run(PID, "compact", &"\n".repeat(modleaf_sdk::LIMIT / 2 + 100))
            .is_err()
    );

    runtime.set_enabled(PID, false).unwrap();
    assert!(!runtime.list().unwrap()[0].enabled);
    assert!(runtime.run(PID, "unique", "first").is_err());
    runtime.set_enabled(PID, true).unwrap();

    let installed_dir = data.join("plugins").join(PID);
    let manifest = installed_dir.join("modleaf.json");
    let original_manifest = fs::read(&manifest).unwrap();
    let mut changed = original_manifest.clone();
    changed.push(b' ');
    fs::write(&manifest, changed).unwrap();
    assert!(
        runtime
            .list()
            .unwrap_err()
            .to_string()
            .contains("manifest was changed")
    );
    assert!(
        runtime
            .run(PID, "unique", "first")
            .unwrap_err()
            .to_string()
            .contains("manifest was changed")
    );
    fs::write(&manifest, original_manifest).unwrap();

    let program = installed_dir.join("program");
    fs::set_permissions(&program, Permissions::from_mode(0o700)).unwrap();
    fs::OpenOptions::new()
        .append(true)
        .open(&program)
        .unwrap()
        .write_all(b"tampered")
        .unwrap();
    assert!(
        runtime
            .run(PID, "unique", "first")
            .unwrap_err()
            .to_string()
            .contains("executable was changed")
    );

    let unrelated = installed_dir.join("unrelated");
    fs::create_dir(&unrelated).unwrap();
    fs::write(unrelated.join("kept"), b"still here").unwrap();
    assert!(runtime.uninstall(PID).is_err());
    assert_eq!(fs::read(unrelated.join("kept")).unwrap(), b"still here");
    assert!(manifest.is_file());
    fs::remove_file(unrelated.join("kept")).unwrap();
    fs::remove_dir(unrelated).unwrap();
    assert!(runtime.uninstall(&PID.to_ascii_uppercase()).is_err());
    runtime.uninstall(PID).unwrap();
    assert!(runtime.list().unwrap().is_empty());
    assert!(source.is_dir());
}

#[test]
fn rejects_reserved_ids_links_and_non_native_launchers() {
    let (_temp, root) = temp();
    let source = root.join("source");
    let data = root.join("data");
    fs::create_dir(&data).unwrap();
    scaffold(&source, PID, TARGET).unwrap();
    assert!(scaffold(&root.join("reserved"), "ORG.MODLEAF.inject", TARGET).is_err());
    let script = source.join("launcher");
    fs::write(&script, b"#! /bin/sh\nexit 0\n").unwrap();
    fs::set_permissions(&script, Permissions::from_mode(0o700)).unwrap();
    let runtime = Runtime::new(&data);
    assert!(
        runtime
            .install(&source.join("modleaf.json"), &script)
            .unwrap_err()
            .to_string()
            .contains("native executables")
    );
    assert!(runtime.list().unwrap().is_empty());

    let linked_source = root.join("source-link");
    symlink(&source, &linked_source).unwrap();
    assert!(
        runtime
            .install(&linked_source.join("modleaf.json"), &script)
            .is_err()
    );
    let malicious_manifest = source.join("manifest-link.json");
    symlink(source.join("modleaf.json"), &malicious_manifest).unwrap();
    assert!(runtime.install(&malicious_manifest, &script).is_err());
    assert!(runtime.list().unwrap().is_empty());

    let other_data = root.join("other-data");
    let outside = root.join("outside");
    fs::create_dir(&other_data).unwrap();
    fs::create_dir(&outside).unwrap();
    symlink(&outside, other_data.join("plugins")).unwrap();
    assert!(Runtime::new(&other_data).list().is_err());
    assert!(fs::read_dir(outside).unwrap().next().is_none());
}
