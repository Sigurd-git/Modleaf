#![forbid(unsafe_code)]

//! Direct access to the Harborleaf v1 archive slot format over FTP, FTPS, and SFTP.

use anyhow::Result;
use sha2::{Digest, Sha256};
use std::fmt;
use std::fs::File;
use std::io::{self, Read, Write};
use std::net::{IpAddr, SocketAddr, TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::time::Duration;
use url::Url;

mod ftp;
mod sftp;

const MANIFEST_LIMIT: u64 = 1 << 20;
const DIRECTORY_LIMIT: usize = 100_000;
const TIMEOUT: Duration = Duration::from_secs(20);

/// An archive profile. The supplied identity must match the existing archive.
pub struct Config {
    pub endpoint: String,
    pub username: String,
    pub root: String,
    pub directory: String,
    pub identity: String,
    pub known_hosts: Option<PathBuf>,
    pub key_file: Option<PathBuf>,
}

/// Stable, sanitized failure classes for callers to inspect with `anyhow::Error::downcast_ref`.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
#[non_exhaustive]
pub enum Error {
    InvalidConfig,
    InvalidKey,
    Missing,
    Conflict,
    Checksum,
    Identity,
    Limit,
    LocalIo,
    Network,
    Protocol,
    Unsupported,
    Permissions,
    Authentication,
    HostKey,
    Tls,
    Random,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::InvalidConfig => "invalid archive transfer configuration",
            Self::InvalidKey => "invalid archive transfer key",
            Self::Missing => "archive entry is missing",
            Self::Conflict => "conflicting archive entries",
            Self::Checksum => "archive checksum or size mismatch",
            Self::Identity => "archive manifest identity mismatch",
            Self::Limit => "archive transfer limit exceeded",
            Self::LocalIo => "local archive I/O failed",
            Self::Network => "archive connection interrupted",
            Self::Protocol => "archive transfer server protocol error",
            Self::Unsupported => "archive transfer operation is unsupported",
            Self::Permissions => "archive transfer access denied",
            Self::Authentication => "archive authentication failed",
            Self::HostKey => "SFTP host key could not be verified",
            Self::Tls => "FTPS certificate verification or TLS handshake failed",
            Self::Random => "archive system randomness unavailable",
        })
    }
}
impl std::error::Error for Error {}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Kind {
    File,
    Directory,
    Other,
}

struct Entry {
    name: String,
    kind: Kind,
    size: Option<u64>,
}

type RemoteResult<T> = std::result::Result<T, Error>;

trait Remote {
    fn stat(&mut self, path: &str) -> RemoteResult<Option<Kind>>;
    fn list(&mut self, path: &str) -> RemoteResult<Vec<Entry>>;
    fn mkdir(&mut self, path: &str) -> RemoteResult<()>;
    // Returns at EOF or after `limit` bytes. The caller always checks the exact byte count and hash.
    fn read(&mut self, path: &str, out: &mut dyn Write, limit: u64) -> RemoteResult<()>;
    fn upload(&mut self, path: &str, file: &mut dyn Read) -> RemoteResult<()>;
    fn rename(&mut self, from: &str, to: &str) -> RemoteResult<()>;
    fn remove(&mut self, path: &str) -> RemoteResult<()>;
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Scheme {
    Ftp,
    Ftps,
    Sftp,
}

struct Endpoint {
    scheme: Scheme,
    host: String,
    port: u16,
}

impl Endpoint {
    fn parse(input: &str) -> RemoteResult<Self> {
        let (scheme, authority) = input.split_once("://").ok_or(Error::InvalidConfig)?;
        if authority.is_empty()
            || authority
                .strip_suffix('/')
                .unwrap_or(authority)
                .contains('/')
            || authority.contains(['@', '?', '#', '\\', '%'])
            || authority
                .chars()
                .any(|c| c.is_control() || c.is_whitespace())
        {
            return Err(Error::InvalidConfig);
        }
        let (scheme, default_port) = match scheme {
            "ftp" => (Scheme::Ftp, 21),
            "ftps" => (Scheme::Ftps, 21),
            "sftp" => (Scheme::Sftp, 22),
            _ => return Err(Error::InvalidConfig),
        };
        let parsed = Url::parse(input).map_err(|_| Error::InvalidConfig)?;
        if !parsed.username().is_empty() || parsed.password().is_some() {
            return Err(Error::InvalidConfig);
        }
        let host = parsed
            .host_str()
            .ok_or(Error::InvalidConfig)?
            .trim_matches(['[', ']'])
            .to_owned();
        let port = parsed.port().unwrap_or(default_port);
        if port == 0 {
            return Err(Error::InvalidConfig);
        }
        if scheme == Scheme::Ftp {
            // Require the literal address to comply with the legacy clear-text policy.
            // The resolved/connected address is checked independently below.
            let raw_host = authority
                .trim_end_matches('/')
                .strip_prefix('[')
                .and_then(|s| s.split_once(']').map(|(ip, _)| ip))
                .unwrap_or_else(|| {
                    authority
                        .trim_end_matches('/')
                        .split(':')
                        .next()
                        .unwrap_or("")
                });
            if !raw_host.eq_ignore_ascii_case("localhost")
                && !raw_host.parse::<IpAddr>().is_ok_and(private_ip)
            {
                return Err(Error::InvalidConfig);
            }
        }
        Ok(Self { scheme, host, port })
    }

    fn connect(&self) -> RemoteResult<TcpStream> {
        let addresses = (self.host.as_str(), self.port)
            .to_socket_addrs()
            .map_err(|_| Error::Network)?;
        for address in addresses.take(16) {
            if self.scheme == Scheme::Ftp
                && (!private_ip(address.ip())
                    || (self.host.eq_ignore_ascii_case("localhost") && !address.ip().is_loopback()))
            {
                continue;
            }
            if let Ok(socket) = dial(address) {
                return Ok(socket);
            }
        }
        Err(Error::Network)
    }
}

fn private_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let octets = v4.octets();
            v4.is_loopback()
                || v4.is_private()
                || (octets[0] == 100 && (64..=127).contains(&octets[1]))
        }
        IpAddr::V6(v6) => v6.is_loopback(),
    }
}

fn dial(address: SocketAddr) -> RemoteResult<TcpStream> {
    let stream = TcpStream::connect_timeout(&address, TIMEOUT).map_err(|_| Error::Network)?;
    stream
        .set_read_timeout(Some(TIMEOUT))
        .map_err(|_| Error::Network)?;
    stream
        .set_write_timeout(Some(TIMEOUT))
        .map_err(|_| Error::Network)?;
    stream.set_nodelay(true).map_err(|_| Error::Network)?;
    Ok(stream)
}

fn safe_leaf(name: &str) -> bool {
    !name.is_empty()
        && !matches!(name, "." | "..")
        && !name.contains(['/', '\\'])
        && !name.chars().any(char::is_control)
}

fn safe_relative(path: &str) -> bool {
    safe_path(path) && !path.split('/').any(|name| name.starts_with('.'))
}

fn safe_path(path: &str) -> bool {
    path.len() <= 1024 && path.split('/').count() <= 32 && path.split('/').all(safe_leaf)
}

fn root_path(path: &str) -> RemoteResult<String> {
    let cleaned = path.trim_end_matches('/');
    if path == "." || path.is_empty() {
        return Ok(String::new());
    }
    if cleaned.is_empty() || !safe_path(cleaned.strip_prefix('/').unwrap_or(cleaned)) {
        return if path == "/" {
            Ok("/".into())
        } else {
            Err(Error::InvalidConfig)
        };
    }
    Ok(cleaned.to_owned())
}

fn join(path: &str, name: &str) -> String {
    if path.is_empty() {
        name.to_owned()
    } else {
        format!("{}/{name}", path.trim_end_matches('/'))
    }
}

fn hex(text: &str, width: usize) -> bool {
    text.len() == width
        && text
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn uuid(text: &str) -> bool {
    text.len() == 36
        && text.bytes().enumerate().all(|(i, b)| {
            if matches!(i, 8 | 13 | 18 | 23) {
                b == b'-'
            } else {
                b.is_ascii_digit() || (b'A'..=b'F').contains(&b)
            }
        })
}

#[derive(Clone)]
enum Key<'a> {
    Object(&'a str),
    Manifest { id: &'a str, compressed: bool },
}

impl<'a> Key<'a> {
    fn parse(key: &'a str) -> RemoteResult<Self> {
        if let Some(hash) = key
            .strip_prefix("objects/")
            .and_then(|name| name.strip_suffix(".bin"))
            && hex(hash, 64)
        {
            return Ok(Self::Object(hash));
        }
        if let Some(name) = key.strip_prefix("records/")
            && let Some((id, suffix)) = name.split_once('.')
            && uuid(id)
            && matches!(suffix, "json" | "codex-zstd")
        {
            return Ok(Self::Manifest {
                id,
                compressed: suffix == "codex-zstd",
            });
        }
        Err(Error::InvalidKey)
    }

    fn slot(&self) -> String {
        match self {
            Self::Object(hash) => format!("objects/{}/{hash}", &hash[..2]),
            Self::Manifest {
                id,
                compressed: false,
            } => format!("records/{id}"),
            Self::Manifest {
                id,
                compressed: true,
            } => format!("records/{id}.codex-zstd"),
        }
    }

    fn valid_size(&self, size: u64) -> bool {
        size > 0
            && size < i64::MAX as u64
            && (matches!(self, Self::Object(_)) || size < MANIFEST_LIMIT)
    }
}

struct Commit {
    path: String,
    sha: String,
    size: u64,
}

/// A synchronous archive session. Use a new session after a network or protocol failure.
pub struct Transfer {
    monitor: leaf_archive_stream::Monitor,
    remote: Box<dyn Remote + Send>,
    root: String,
    base: String,
    identity: String,
}

impl Transfer {
    /// Establish a verified session. This does not create remote directories.
    ///
    /// For SFTP, a configured key uses `password` as its passphrase. Without a key,
    /// `password` is the account password. Host-key checking is always strict.
    pub fn connect(config: Config, password: &str) -> Result<Self> {
        let endpoint = Endpoint::parse(&config.endpoint)?;
        let root = root_path(&config.root)?;
        if !hex(&config.identity, 64)
            || !safe_relative(&config.directory)
            || config.username.is_empty()
            || config.username.len() > 1024
            || config.username.chars().any(char::is_control)
            || password.len() > 64 * 1024
            || (endpoint.scheme != Scheme::Sftp
                && (password.chars().any(char::is_control)
                    || config.known_hosts.is_some()
                    || config.key_file.is_some()))
        {
            return Err(Error::InvalidConfig.into());
        }
        let remote: Box<dyn Remote + Send> = match endpoint.scheme {
            Scheme::Ftp | Scheme::Ftps => {
                Box::new(ftp::Ftp::connect(&endpoint, &config.username, password)?)
            }
            Scheme::Sftp => Box::new(sftp::Sftp::connect(&endpoint, &config, password)?),
        };
        Ok(Self {
            remote,
            monitor: Default::default(),
            root,
            base: format!(
                "{}/harborleaf-transfer-v1/{}",
                config.directory, config.identity
            ),
            identity: config.identity,
        })
    }

    /// Validate the selected root and check for the archive without creating directories.
    pub fn probe(&mut self) -> Result<bool> {
        self.check_root()?;
        match self.walk("records", false) {
            Ok(()) => Ok(true),
            Err(error) if is(&error, Error::Missing) => Ok(false),
            Err(error) => Err(error),
        }
    }

    /// Create the archive directories beneath an existing configured root.
    pub fn prepare(&mut self) -> Result<()> {
        self.check_root()?;
        self.walk("objects", true)?;
        self.walk("records", true)
    }

    /// List logical manifest filenames in sorted order.
    ///
    /// Includes recognizable damaged entries so callers can report their individual
    /// failures from `get`. A pending-only slot is invisible. No body is trusted here.
    pub fn manifests(&mut self) -> Result<Vec<String>> {
        if !self.probe()? {
            return Ok(Vec::new());
        }
        let path = self.path("records");
        let mut names = Vec::new();
        for entry in self.remote.list(&path)? {
            let filename = if uuid(&entry.name) {
                format!("{}.json", entry.name)
            } else if entry.name.strip_suffix(".codex-zstd").is_some_and(uuid) {
                entry.name
            } else {
                continue;
            };
            let candidate = Key::parse(&format!("records/{filename}"))?.slot();
            if entry.kind == Kind::Directory {
                match self.select_at(&candidate, None) {
                    Ok(_) => (),
                    Err(err) if is(&err, Error::Missing) => continue,
                    Err(err) if damaged(&err) => (),
                    Err(err) => return Err(err),
                }
            }
            names.push(filename);
        }
        names.sort_unstable();
        names.dedup();
        Ok(names)
    }

    /// Check presence and committed size. For manifests this also verifies the
    /// bounded body and its identity. Objects are verified by `get` and `put`.
    pub fn contains(&mut self, key: &str, size: u64) -> Result<bool> {
        let key = Key::parse(key)?;
        if !key.valid_size(size) {
            return Err(Error::InvalidKey.into());
        }
        match self.select(&key) {
            Ok(commit) if commit.size == size => {
                if let Key::Manifest { id, .. } = key {
                    self.verified_version(&commit, id)?;
                }
                Ok(true)
            }
            Ok(_) => Err(Error::Checksum.into()),
            Err(err) if is(&err, Error::Missing) => Ok(false),
            Err(err) => Err(err),
        }
    }

    /// Fetch the committed bytes, checking length and SHA-256.
    ///
    /// A failed object fetch can leave partial bytes in the writer. Use a disposable
    /// file or buffer and only move it into place after this method succeeds.
    pub fn get(&mut self, key: &str, to: &mut dyn Write, limit: u64) -> Result<()> {
        let key = Key::parse(key)?;
        let commit = self.select(&key)?;
        if commit.size > limit {
            return Err(Error::Limit.into());
        }
        match key {
            Key::Object(_) => self.read_verified(&commit, to),
            Key::Manifest { id, .. } => {
                let mut body = Vec::new();
                self.read_verified(&commit, &mut body)?;
                self.manifest_version(&body, id)?;
                to.write_all(&body).map_err(|_| Error::LocalIo.into())
            }
        }
    }

    pub fn put_tracked(
        &mut self,
        key: &str,
        from: &Path,
        sha: &str,
        size: u64,
        monitor: leaf_archive_stream::Monitor,
    ) -> Result<()> {
        self.monitor = monitor;
        let result = self.put(key, from, sha, size);
        self.monitor = Default::default();
        result
    }

    /// Verify and publish a backup, or verify an existing byte-identical commit.
    /// Final commit names are random. Existing commits are never deliberately overwritten.
    pub fn put(&mut self, key: &str, from: &Path, sha: &str, size: u64) -> Result<()> {
        let key = Key::parse(key)?;
        if !hex(sha, 64) || !key.valid_size(size) || matches!(key, Key::Object(hash) if hash != sha)
        {
            return Err(Error::InvalidKey.into());
        }
        match self.select(&key) {
            Ok(commit) => return self.verify_existing(&key, &commit, sha, size),
            Err(error) if is(&error, Error::Missing) => (),
            Err(error) => return Err(error),
        }
        let metadata = from.metadata().map_err(|_| Error::LocalIo)?;
        if !metadata.is_file() || metadata.len() != size {
            return Err(Error::Checksum.into());
        }
        let mut file = File::open(from).map_err(|_| Error::LocalIo)?;
        let metadata = file.metadata().map_err(|_| Error::LocalIo)?;
        if !metadata.is_file() || metadata.len() != size {
            return Err(Error::Checksum.into());
        }
        let slot = key.slot();
        // Validate bounded manifest bytes before creating any staging entry.
        let mut body = Vec::new();
        if let Key::Manifest { id, .. } = key {
            (&mut file)
                .take(size + 1)
                .read_to_end(&mut body)
                .map_err(|_| Error::LocalIo)?;
            if body.len() as u64 != size || format!("{:x}", Sha256::digest(&body)) != sha {
                return Err(Error::Checksum.into());
            }
            self.manifest_version(&body, id)?;
        }
        self.check_root()?;
        self.walk(&slot, true)?;
        let mut nonce = [0u8; 16];
        getrandom::fill(&mut nonce).map_err(|_| Error::Random)?;
        let nonce: String = nonce.iter().map(|byte| format!("{byte:02x}")).collect();
        let stage = Commit {
            path: self.path(&format!("{slot}/pending-{nonce}")),
            sha: sha.into(),
            size,
        };
        let final_commit = Commit {
            path: self.path(&format!("{slot}/{sha}-{nonce}")),
            sha: sha.into(),
            size,
        };
        if self.remote.stat(&stage.path)?.is_some()
            || self.remote.stat(&final_commit.path)?.is_some()
        {
            return Err(Error::Conflict.into());
        }
        let mut moved = false;
        let mut staged = false;
        let result = (|| {
            if matches!(key, Key::Object(_)) {
                let mut bounded = (&mut file).take(size);
                let mut reader =
                    self.monitor
                        .stream(&mut bounded, leaf_archive_stream::Phase::Upload, size)?;
                self.remote.upload(&stage.path, &mut reader)?;
                staged = true;
                if bounded.limit() != 0 {
                    return Err(Error::Checksum.into());
                }
                let mut extra = [0u8; 1];
                if file.read(&mut extra).map_err(|_| Error::LocalIo)? != 0 {
                    return Err(Error::Checksum.into());
                }
            } else {
                self.remote.upload(&stage.path, &mut body.as_slice())?;
                staged = true;
            }
            self.read_verified(&stage, &mut io::sink())?;
            match self.select(&key) {
                Ok(commit) => return self.verify_existing(&key, &commit, sha, size),
                Err(error) if is(&error, Error::Missing) => (),
                Err(error) => return Err(error),
            }
            self.remote.rename(&stage.path, &final_commit.path)?;
            moved = true;
            let selected = self.select(&key)?;
            if selected.sha != sha || selected.size != size {
                return Err(Error::Conflict.into());
            }
            self.read_verified(&final_commit, &mut io::sink())
        })();
        if staged && !moved {
            let _ = self.remote.remove(&stage.path);
        }
        result
    }

    fn check_root(&mut self) -> Result<()> {
        let mut path = if self.root.starts_with('/') {
            "/".to_owned()
        } else {
            String::new()
        };
        require_dir(self.remote.stat(&path)?)?;
        for name in self
            .root
            .trim_matches('/')
            .split('/')
            .filter(|s| !s.is_empty())
        {
            path = join(&path, name);
            require_dir(self.remote.stat(&path)?)?;
        }
        Ok(())
    }

    fn path(&self, relative: &str) -> String {
        join(&self.root, &join(&self.base, relative))
    }

    fn walk(&mut self, relative: &str, create: bool) -> Result<()> {
        let mut path = self.root.clone();
        for name in self.base.split('/').chain(relative.split('/')) {
            path = join(&path, name);
            match self.remote.stat(&path)? {
                Some(Kind::Directory) => continue,
                Some(_) => return Err(Error::Conflict.into()),
                None if !create => return Err(Error::Missing.into()),
                None => (),
            }
            let created = self.remote.mkdir(&path);
            match self.remote.stat(&path)? {
                Some(Kind::Directory) => (),
                Some(_) => return Err(Error::Conflict.into()),
                None => {
                    created?;
                    return Err(Error::Protocol.into());
                }
            }
        }
        Ok(())
    }

    fn select(&mut self, key: &Key<'_>) -> Result<Commit> {
        let slot = key.slot();
        self.check_root()?;
        self.walk(&slot, false)?;
        self.select_at(&slot, Some(key))
    }

    fn select_at(&mut self, slot: &str, key: Option<&Key<'_>>) -> Result<Commit> {
        let path = self.path(slot);
        let mut entries = self.remote.list(&path)?;
        entries.sort_unstable_by(|a, b| a.name.cmp(&b.name));
        let mut selected: Option<Commit> = None;
        let mut canonical = None;
        for entry in entries {
            let Some((sha, nonce)) = entry.name.split_once('-') else {
                continue;
            };
            if !hex(sha, 64) || !hex(nonce, 32) {
                continue;
            }
            let Some(size) = entry.size else {
                return Err(Error::Checksum.into());
            };
            let good_size = match key {
                Some(key) => key.valid_size(size),
                None => size > 0 && size < MANIFEST_LIMIT,
            };
            if entry.kind != Kind::File || !good_size {
                return Err(Error::Checksum.into());
            }
            if matches!(key, Some(Key::Object(hash)) if *hash != sha) {
                return Err(Error::Conflict.into());
            }
            let candidate = Commit {
                path: join(&path, &entry.name),
                sha: sha.to_owned(),
                size,
            };
            let Some(first) = &selected else {
                selected = Some(candidate);
                continue;
            };
            if first.sha == sha {
                if first.size != size {
                    return Err(Error::Checksum.into());
                }
                continue;
            }
            let raw_id = slot.rsplit('/').next().ok_or(Error::InvalidKey)?;
            let id = raw_id.strip_suffix(".codex-zstd").unwrap_or(raw_id);
            if canonical.is_none() {
                canonical = Some(self.verified_version(first, id)?);
            }
            if canonical.as_ref() != Some(&self.verified_version(&candidate, id)?) {
                return Err(Error::Conflict.into());
            }
        }
        Ok(selected.ok_or(Error::Missing)?)
    }

    fn manifest_version(
        &self,
        body: &[u8],
        id: &str,
    ) -> Result<serde_json::Map<String, serde_json::Value>> {
        let mut value: serde_json::Map<String, serde_json::Value> =
            serde_json::from_slice(body).map_err(|_| Error::Checksum)?;
        if value.get("id").and_then(serde_json::Value::as_str) != Some(id)
            || value.get("target").and_then(serde_json::Value::as_str) != Some(&self.identity)
        {
            return Err(Error::Identity.into());
        }
        if !value.remove("archived").is_some_and(|v| v.is_number()) {
            return Err(Error::Checksum.into());
        }
        Ok(value)
    }

    fn verified_version(
        &mut self,
        commit: &Commit,
        id: &str,
    ) -> Result<serde_json::Map<String, serde_json::Value>> {
        let mut data = Vec::new();
        self.read_verified(commit, &mut data)?;
        self.manifest_version(&data, id)
    }

    fn verify_existing(
        &mut self,
        key: &Key<'_>,
        commit: &Commit,
        sha: &str,
        size: u64,
    ) -> Result<()> {
        if commit.sha != sha || commit.size != size {
            return Err(Error::Conflict.into());
        }
        if let Key::Manifest { id, .. } = key {
            self.verified_version(commit, id)?;
            Ok(())
        } else {
            self.read_verified(commit, &mut io::sink())
        }
    }

    fn read_verified(&mut self, commit: &Commit, to: &mut dyn Write) -> Result<()> {
        let mut output =
            self.monitor
                .stream(to, leaf_archive_stream::Phase::Verify, commit.size)?;
        let mut verified = VerifyWriter {
            output: &mut output,
            remaining: commit.size,
            hash: Sha256::new(),
            overflow: false,
            local_error: false,
        };
        let result = self
            .remote
            .read(&commit.path, &mut verified, commit.size + 1);
        if verified.overflow {
            return Err(Error::Checksum.into());
        }
        if verified.local_error {
            return Err(Error::LocalIo.into());
        }
        result?;
        if verified.remaining != 0 || format!("{:x}", verified.hash.finalize()) != commit.sha {
            return Err(Error::Checksum.into());
        }
        Ok(())
    }
}

fn require_dir(kind: Option<Kind>) -> RemoteResult<()> {
    match kind {
        Some(Kind::Directory) => Ok(()),
        Some(_) => Err(Error::Conflict),
        None => Err(Error::Missing),
    }
}

fn is(err: &anyhow::Error, kind: Error) -> bool {
    err.downcast_ref::<Error>() == Some(&kind)
}

fn damaged(err: &anyhow::Error) -> bool {
    matches!(
        err.downcast_ref::<Error>(),
        Some(Error::Conflict | Error::Checksum | Error::Identity)
    )
}

struct VerifyWriter<'a> {
    output: &'a mut dyn Write,
    remaining: u64,
    hash: Sha256,
    overflow: bool,
    local_error: bool,
}

impl Write for VerifyWriter<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() as u64 > self.remaining {
            self.overflow = true;
            return Err(io::ErrorKind::InvalidData.into());
        }
        self.output
            .write_all(bytes)
            .inspect_err(|_| self.local_error = true)?;
        self.remaining -= bytes.len() as u64;
        self.hash.update(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_public_cleartext_and_embedded_credentials() {
        for endpoint in [
            "ftp://8.8.8.8",
            "ftp://example.com",
            "ftp://example.internal",
            "ftp://100.128.0.1",
            "ftp://2130706433",
            "ftp://user:secret@localhost",
            "sftp://host:22/../",
            "ftps://host:21?token=private",
            "ftps://host:0",
        ] {
            assert!(matches!(
                Endpoint::parse(endpoint),
                Err(Error::InvalidConfig)
            ));
        }
        for endpoint in [
            "ftp://localhost",
            "ftp://127.0.0.1",
            "ftp://[::1]:2121",
            "ftp://10.0.0.1",
            "ftp://100.64.0.1",
            "ftps://public.example",
            "sftp://public.example:2222",
        ] {
            assert!(Endpoint::parse(endpoint).is_ok(), "{endpoint}");
        }
    }

    #[test]
    fn maps_legacy_slots_without_accepting_traversal() {
        let id = "8CD5B120-11EC-4373-AC89-0123456789AB";
        let hash = "1234".repeat(16);
        let object = format!("objects/{hash}.bin");
        assert_eq!(
            Key::parse(&object).unwrap().slot(),
            format!("objects/12/{hash}")
        );
        assert_eq!(
            Key::parse(&format!("records/{id}.json")).unwrap().slot(),
            format!("records/{id}")
        );
        assert_eq!(
            Key::parse(&format!("records/{id}.codex-zstd"))
                .unwrap()
                .slot(),
            format!("records/{id}.codex-zstd")
        );
        for invalid in [
            "records/../x.json",
            "objects/../../secret.bin",
            "/records/anything.json",
            "records/x.json\r\nNOOP",
            "records/8cd5b120-11ec-4373-ac89-0123456789ab.json",
            "records/8CD5B120-11EC-4373-AC89-0123456789AB.json.zst",
        ] {
            assert!(matches!(Key::parse(invalid), Err(Error::InvalidKey)));
        }
        assert!(root_path("/data/.archive/").is_ok());
        assert!(root_path("/data/../archive").is_err());
        assert!(!safe_relative("data/.archive"));
        assert!(
            !Key::Manifest {
                id,
                compressed: false
            }
            .valid_size(MANIFEST_LIMIT)
        );
    }

    #[test]
    fn bounded_writer_does_not_expose_excess_bytes() {
        let mut output = Vec::new();
        let mut writer = VerifyWriter {
            output: &mut output,
            remaining: 5,
            hash: Sha256::new(),
            overflow: false,
            local_error: false,
        };
        writer.write_all(b"abc").unwrap();
        assert!(writer.write_all(b"def").is_err());
        assert!(writer.overflow);
        assert_eq!(output, b"abc");
    }
}
