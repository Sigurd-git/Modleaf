//! Test only against explicitly supplied, freshly created loopback fixtures.
//!
//! `LEAF_ARCHIVE_FIXTURE_DIR` must contain `.leaf-archive-fixture` and
//! `ftp`, `ftps`, `sftp`, `ftps-wrong-host` and `ftps-wrong-data` directories.
//! Each contains `endpoint`, a text file with a loopback URL, and `data`, an
//! empty writable directory the server exposes at FTP path `/data` or the
//! same absolute SFTP path. All servers accept fixture / fixture-only. FTPS
//! must offer explicit TLS, with the test CA supplied in `SSL_CERT_FILE`.
//! In the negative FTPS fixtures the control or data certificate must carry
//! a mismatched hostname. The SFTP directory also contains `known_hosts`,
//! `wrong-host-key`, and `client-key`, a separate authorized private key
//! encrypted with the synthetic passphrase fixture-passphrase.
use leaf_archive_transfer::{Config, Error, Transfer};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::{env, fs};

const ID: &str = "8CD5B120-11EC-4373-AC89-0123456789AB";
const COMPRESSED: &str = "8CD5B120-11EC-4373-AC89-0123456789AC";
const WRONG_ID: &str = "8CD5B120-11EC-4373-AC89-0123456789AD";
const PENDING: &str = "8CD5B120-11EC-4373-AC89-0123456789AE";
const DIRECTORY: &str = "Fixture Archive";
const IDENTITY: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const OTHER_IDENTITY: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn body(id: &str, target: &str, stamp: u32, path: &str) -> Vec<u8> {
    serde_json::to_vec(&serde_json::json!({"id":id,"target":target,"archived":stamp,"path":path}))
        .expect("fixture manifest")
}

fn profile(endpoint: &str, root: &str, keys: Option<PathBuf>) -> Config {
    assert!(endpoint.contains("://127.0.0.1:") || endpoint.contains("://localhost:"));
    Config {
        endpoint: endpoint.into(),
        username: "fixture".into(),
        root: root.into(),
        directory: DIRECTORY.into(),
        identity: IDENTITY.into(),
        known_hosts: keys,
        key_file: None,
    }
}

fn expected(result: anyhow::Result<()>, expected: Error) {
    let error = result.expect_err("operation should be rejected");
    assert_eq!(error.downcast_ref::<Error>(), Some(&expected), "{error:#}");
}

fn seed(slot: &Path, bytes: &[u8], nonce: char) {
    fs::create_dir_all(slot).unwrap();
    fs::write(
        slot.join(format!(
            "{}-{}",
            digest(bytes),
            nonce.to_string().repeat(32)
        )),
        bytes,
    )
    .unwrap();
}

fn alternate(
    case: &str,
    endpoint: &str,
    root: &str,
    keys: Option<PathBuf>,
    key: Option<PathBuf>,
    password: &str,
) -> Transfer {
    let mut config = profile(endpoint, root, keys);
    config.key_file = key;
    Transfer::connect(config, password).unwrap_or_else(|e| panic!("{case} connect: {e:#}"))
}

fn exercise(case: &str, endpoint: &str, root: &str, disk: &Path, keys: Option<PathBuf>) {
    let mut probe = alternate(case, endpoint, root, keys.clone(), None, "fixture-only");
    assert!(
        !probe
            .probe()
            .unwrap_or_else(|e| panic!("{case} new location probe: {e:#}"))
    );
    assert!(!disk.join(DIRECTORY).exists(), "probe wrote to {case}");
    drop(probe);
    let catalog = disk
        .join(DIRECTORY)
        .join("modleaf-transfer-v1")
        .join(IDENTITY);
    let old = catalog.join("records").join(ID);
    let compressed = catalog
        .join("records")
        .join(format!("{COMPRESSED}.codex-zstd"));
    let pending = catalog.join("records").join(PENDING);
    let misdirected = catalog.join("records").join(WRONG_ID);
    let old_body = body(ID, IDENTITY, 1, "old.jsonl");
    let compressed_body = body(COMPRESSED, IDENTITY, 2, "compressed.jsonl.zst");
    seed(&old, &old_body, '1');
    seed(&old, &body(ID, IDENTITY, 3, "old.jsonl"), '2');
    seed(&compressed, &compressed_body, '3');
    seed(
        &misdirected,
        &body(WRONG_ID, OTHER_IDENTITY, 1, "untouched.jsonl"),
        '5',
    );
    fs::create_dir_all(&pending).unwrap();
    fs::write(pending.join("pending-test"), b"unfinished").unwrap();

    let mut transfer = alternate(case, endpoint, root, keys.clone(), None, "fixture-only");
    assert!(
        transfer
            .probe()
            .unwrap_or_else(|e| panic!("{case} probe: {e:#}"))
    );
    transfer
        .prepare()
        .unwrap_or_else(|e| panic!("{case} prepare: {e:#}"));
    assert_eq!(
        transfer
            .manifests()
            .unwrap_or_else(|e| panic!("{case} manifests: {e:#}")),
        vec![
            format!("{ID}.json"),
            format!("{COMPRESSED}.codex-zstd"),
            format!("{WRONG_ID}.json")
        ]
    );
    let mut out = Vec::new();
    transfer
        .get(&format!("records/{ID}.json"), &mut out, 4096)
        .unwrap();
    assert!([old_body, body(ID, IDENTITY, 3, "old.jsonl")].contains(&out));
    out.clear();
    transfer
        .get(&format!("records/{COMPRESSED}.codex-zstd"), &mut out, 4096)
        .unwrap();
    assert_eq!(out, compressed_body);
    out.clear();
    expected(
        transfer.get(&format!("records/{WRONG_ID}.json"), &mut out, 4096),
        Error::Identity,
    );
    assert!(out.is_empty());
    let wrong_size = body(WRONG_ID, OTHER_IDENTITY, 1, "untouched.jsonl").len();
    let wrong_check = transfer.contains(&format!("records/{WRONG_ID}.json"), wrong_size as u64);
    assert_eq!(
        wrong_check.unwrap_err().downcast_ref::<Error>(),
        Some(&Error::Identity)
    );
    expected(
        transfer.get(&format!("records/{PENDING}.json"), &mut out, 4096),
        Error::Missing,
    );
    seed(&old, &body(ID, IDENTITY, 1, "conflicting.jsonl"), '4');
    expected(
        transfer.get(&format!("records/{ID}.json"), &mut out, 4096),
        Error::Conflict,
    );

    let local = tempfile::tempdir().unwrap();
    let file = local.path().join("object");
    let content: Vec<u8> = (0..(1024 * 1024 + 37)).map(|i| (i % 251) as u8).collect();
    let hash = digest(&content);
    let size = content.len() as u64;
    let key = format!("objects/{hash}.bin");
    let mut bad_object = content.clone();
    bad_object[0] ^= 1;
    fs::write(&file, &bad_object).unwrap();
    expected(transfer.put(&key, &file, &hash, size), Error::Checksum);
    assert!(!transfer.contains(&key, size).unwrap());
    fs::write(&file, &content).unwrap();
    assert!(!transfer.contains(&key, size).unwrap());
    transfer
        .put(&key, &file, &hash, size)
        .unwrap_or_else(|e| panic!("{case} object put: {e:#}"));
    let slot = catalog.join("objects").join(&hash[..2]).join(&hash);
    let entries: Vec<_> = fs::read_dir(&slot)
        .unwrap()
        .map(|entry| entry.unwrap())
        .collect();
    assert_eq!(entries.len(), 1);
    assert_eq!(fs::read(entries[0].path()).unwrap(), content);
    assert!(transfer.contains(&key, size).unwrap());
    transfer.put(&key, &file, &hash, size).unwrap();
    expected(transfer.get(&key, &mut out, size - 1), Error::Limit);
    transfer.get(&key, &mut out, size).unwrap();
    assert_eq!(out, content);

    let manifest = body(PENDING, IDENTITY, 1, "new.json");
    fs::write(&file, &manifest).unwrap();
    let manifest_key = format!("records/{PENDING}.json");
    transfer
        .put(
            &manifest_key,
            &file,
            &digest(&manifest),
            manifest.len() as u64,
        )
        .unwrap();
    out.clear();
    transfer.get(&manifest_key, &mut out, 4096).unwrap();
    assert_eq!(out, manifest);
    let bad = body(PENDING, OTHER_IDENTITY, 1, "forged.json");
    fs::write(&file, &bad).unwrap();
    expected(
        transfer.put(&manifest_key, &file, &digest(&bad), bad.len() as u64),
        Error::Conflict,
    );

    // Change the committed contents while keeping the size and name. The metadata
    // check still succeeds. A fetch must detect the corruption.
    let mut changed = content.clone();
    changed[0] ^= 1;
    fs::write(entries[0].path(), &changed).unwrap();
    assert!(transfer.contains(&key, size).unwrap());
    expected(
        transfer.get(&key, &mut std::io::sink(), size),
        Error::Checksum,
    );
    drop(transfer);

    // This fixture uses a separately generated key for password-free auth and an
    // explicit, intentionally mismatched known_hosts file for the rejection case.
    if case == "sftp" {
        let fixture_dir = disk.parent().unwrap();
        let bad_keys = Some(fixture_dir.join("wrong-host-key"));
        let code = Transfer::connect(profile(endpoint, root, bad_keys), "fixture-only")
            .err()
            .unwrap();
        assert_eq!(
            code.downcast_ref::<Error>(),
            Some(&Error::HostKey),
            "{code:#}"
        );
        let client_key = Some(fixture_dir.join("client-key"));
        let mut key_transfer =
            alternate(case, endpoint, root, keys, client_key, "fixture-passphrase");
        assert!(key_transfer.contains(&key, size).unwrap());
    }
}

#[test]
#[ignore = "requires explicitly configured disposable Go or independent loopback servers"]
fn independent_loopback() {
    let fixtures =
        PathBuf::from(env::var_os("LEAF_ARCHIVE_FIXTURE_DIR").expect("fixture directory"));
    assert!(fixtures.join(".leaf-archive-fixture").is_file());
    for case in ["ftp", "ftps", "sftp"] {
        let side = fixtures.join(case);
        let endpoint = fs::read_to_string(side.join("endpoint")).expect("loopback endpoint");
        let disk = side.join("data");
        let root = if case == "sftp" {
            disk.to_str().unwrap()
        } else {
            "/data"
        };
        let keys = (case == "sftp").then(|| side.join("known_hosts"));
        exercise(case, endpoint.trim(), root, &disk, keys);
        eprintln!(
            "{case} passed archive layout, new publication, read-back, conflicts and digest checks"
        );
    }
    let bad = fs::read_to_string(fixtures.join("ftps-wrong-host").join("endpoint")).unwrap();
    let error = Transfer::connect(profile(bad.trim(), "/data", None), "fixture-only")
        .err()
        .unwrap();
    assert_eq!(
        error.downcast_ref::<Error>(),
        Some(&Error::Tls),
        "{error:#}"
    );
    let bad = fs::read_to_string(fixtures.join("ftps-wrong-data").join("endpoint")).unwrap();
    let mut client = Transfer::connect(profile(bad.trim(), "/data", None), "fixture-only").unwrap();
    expected(client.prepare(), Error::Tls);
}
