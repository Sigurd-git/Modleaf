# Leaf Archive Transfer

A synchronous Rust library for reading and publishing Harborleaf v1 archive
objects and manifests over direct FTP, explicit FTPS and SFTP. TLS, SSH and SFTP
run in Rust. This library does not launch any external commands. On each
platform, the operating system supplies the trust anchors for FTPS.

## Configuration

- Use an endpoint such as `ftp://127.0.0.1:21`, `ftps://files.example.org:21`,
  or `sftp://files.example.org:22`. Supply the remote path in `root`.
- `root` addresses an existing server directory. Relative paths start at the
  authenticated server working directory. `directory` is the existing archive
  directory name. Supply the 64-character lowercase hexadecimal `identity`
  from the original archive profile. For an existing Harborleaf profile,
  preserve its identity derivation and the original root string it hashed.
- Plaintext FTP is accepted for loopback, RFC 1918 IPv4, and RFC 6598 IPv4
  shared space. Only the literal hostname `localhost` is accepted, and it must
  resolve to a loopback address. Passive data connections always use the IP
  address of the control connection.
- `ftps` performs explicit `AUTH TLS` over the regular FTP port before credentials
  are sent and requires `PROT P` for data. TLS 1.2 and 1.3 validate the server
  identity on the control and data connections. The usual `SSL_CERT_FILE` and
  `SSL_CERT_DIR` inputs for native root loading can select a private CA bundle.
- SFTP requires an already trusted OpenSSH-format host key entry and rejects
  unknown or changed keys. Set `known_hosts` or use the default
  `~/.ssh/known_hosts`. With `key_file`, `password` is the private-key
  passphrase. Without `key_file`, it is the SSH password. No implicit SSH agent,
  command-based SSH, SSH configuration, proxy, or interactive login is used.

## Archive layout and integrity

Under `<root>/<directory>/harborleaf-transfer-v1/<identity>`, logical keys map
to these remote directories.

| Logical key | Slot |
| --- | --- |
| `objects/<sha>.bin` | `objects/<sha first two characters>/<sha>` |
| `records/<UUID>.json` | `records/<UUID>` |
| `records/<UUID>.codex-zstd` | `records/<UUID>.codex-zstd` |

IDs use the original uppercase UUID spelling. A slot publishes a file named
`<sha256>-<32 lowercase hexadecimal random characters>`. Uploads use a fresh
`pending-<nonce>` name, verify its size and SHA-256 by downloading it, check
for existing publications, rename, and read back the published bytes. Pending
entries remain invisible and an interrupted connection can leave them on the
server. Raw FTP rename has no portable atomic no-replace operation, so random
commit names avoid deliberately targeting an existing file. Incompatible
concurrent publications cause subsequent reads to fail with a conflict. Two
verified manifest copies can share a slot if their JSON fields agree after
removing the original `archived` timestamp.

`manifests` reports logical filenames and can include damaged entries as
candidates. `get` validates the selected entry's SHA-256 and length. Reading or
writing a manifest also checks its `id` and `target` against the logical key and
archive identity. `contains` checks object metadata and validates the bounded
body for a manifest. The higher-level application is responsible for validating
the full manifest schema, and for writing downloads into a disposable file
before installing them locally. An object write to the caller's stream can
precede detection of a checksum or network error.

## Boundaries and validation

Only passive FTP is implemented. MLSx and conventional UNIX and DOS listings
are supported. The connection returns an access error for FTP failures that
do not establish absence. FTPS requires valid TLS and a proper data-channel
shutdown. SFTP uses protocol version 3. Opening another session is recommended
after a network failure or interrupted FTP data command. No write-back,
remote cleanup job, automatic host-key acceptance, existing archive rewrite,
or implicit TLS on the FTPS port is performed.

On Rust 1.95, run `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`,
and `cargo test`. The optional `independent_loopback` integration test requires
new disposable loopback fixtures and explicitly supplied
`LEAF_ARCHIVE_FIXTURE_DIR`. It exercises the original storage layout and public
API against independent servers, including protected data connections, bad
host keys, bad certificates, archive identity mismatches and on-disk corruption.
The fixture contract is documented at the top of `tests/loopback.rs`.
