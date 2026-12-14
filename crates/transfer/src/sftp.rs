use crate::{
    Config, DIRECTORY_LIMIT, Endpoint, Entry, Error, Kind, Remote, RemoteResult, safe_leaf,
};
use puressh::client::{Client, Config as SshConfig, HostKeyPolicy, KnownHostsPolicy, TofuAction};
use puressh::key::PrivateKey;
use puressh::known_hosts::KnownHosts;
use puressh::sftp::{Attrs, FXF_CREAT, FXF_EXCL, FXF_READ, FXF_WRITE, FxpStatus, SftpError};
use puressh::shared::{SftpSession, SharedClient};
use std::fs::File;
use std::io::{Read, Write};
use std::path::Path;
use std::sync::{Arc, Mutex};
use zeroize::Zeroizing;

const SSH_FILE_LIMIT: u64 = 8 * 1024 * 1024;
const CHUNK: usize = 32 * 1024;

pub(super) struct Sftp(SftpSession);

impl Sftp {
    pub(super) fn connect(
        endpoint: &Endpoint,
        config: &Config,
        password: &str,
    ) -> RemoteResult<Self> {
        let default_known_hosts;
        let hosts_path = match config.known_hosts.as_deref() {
            Some(path) => path,
            None => {
                default_known_hosts = dirs::home_dir()
                    .ok_or(Error::HostKey)?
                    .join(".ssh/known_hosts");
                &default_known_hosts
            }
        };
        let known_hosts = read_local(hosts_path).map_err(|_| Error::HostKey)?;
        let store = Arc::new(Mutex::new(KnownHosts::from_bytes(&known_hosts)));
        let mut policy = KnownHostsPolicy::strict(store);
        policy.notice = Some(Arc::new(|_| {}));
        // Keep strict rejection while suppressing the library's interactive
        // mismatch banner. The caller receives only Error::HostKey.
        policy.on_mismatch = TofuAction::PromptDetailed(Arc::new(|_| false));
        let key = if let Some(path) = config.key_file.as_deref() {
            let bytes = Zeroizing::new(read_local(path)?);
            let input = std::str::from_utf8(&bytes).map_err(|_| Error::Authentication)?;
            let passphrase = (!password.is_empty()).then_some(password.as_bytes());
            let private =
                PrivateKey::parse_pem(input, passphrase).map_err(|_| Error::Authentication)?;
            Some(private.into_host_key().map_err(|_| Error::Authentication)?)
        } else {
            None
        };
        let socket = endpoint.connect()?;
        let mut client = Client::connect_via(
            Box::new(socket),
            &endpoint.host,
            endpoint.port,
            SshConfig::new(HostKeyPolicy::KnownHosts(policy)),
        )
        .map_err(ssh_error)?;
        if let Some(key) = key {
            client
                .authenticate_publickey(&config.username, key)
                .map_err(ssh_error)?;
        } else {
            client
                .authenticate_password(&config.username, password)
                .map_err(ssh_error)?;
        }
        let session = SharedClient::from(client).sftp().map_err(ssh_error)?;
        if session.server_version() != 3 {
            return Err(Error::Protocol);
        }
        Ok(Self(session))
    }
}

fn read_local(path: &Path) -> RemoteResult<Vec<u8>> {
    let metadata = path.metadata().map_err(|_| Error::LocalIo)?;
    if !metadata.is_file() || metadata.len() > SSH_FILE_LIMIT {
        return Err(Error::LocalIo);
    }
    let mut bytes = Vec::new();
    File::open(path)
        .map_err(|_| Error::LocalIo)?
        .take(SSH_FILE_LIMIT + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| Error::LocalIo)?;
    if bytes.len() as u64 > SSH_FILE_LIMIT {
        return Err(Error::Limit);
    }
    Ok(bytes)
}

fn ssh_error(error: puressh::Error) -> Error {
    match error {
        puressh::Error::HostKeyRejected
        | puressh::Error::BadSignature
        | puressh::Error::CertExpired
        | puressh::Error::CertNotYetValid
        | puressh::Error::CertPrincipalMismatch
        | puressh::Error::CertTypeMismatch
        | puressh::Error::CertUnknownCriticalOption
        | puressh::Error::CertBadCaSignature => Error::HostKey,
        puressh::Error::AuthFailed => Error::Authentication,
        puressh::Error::Io(_) => Error::Network,
        _ => Error::Protocol,
    }
}

fn sftp_error(error: SftpError) -> Error {
    match error {
        SftpError::Status {
            code: FxpStatus::NoSuchFile,
            ..
        } => Error::Missing,
        SftpError::Status {
            code: FxpStatus::PermissionDenied,
            ..
        } => Error::Permissions,
        SftpError::Io(_)
        | SftpError::Status {
            code: FxpStatus::NoConnection | FxpStatus::ConnectionLost,
            ..
        } => Error::Network,
        _ => Error::Protocol,
    }
}

fn kind(attrs: &Attrs) -> Kind {
    if attrs.is_dir() {
        Kind::Directory
    } else if attrs.is_file() {
        Kind::File
    } else {
        Kind::Other
    }
}

impl Remote for Sftp {
    fn stat(&mut self, path: &str) -> RemoteResult<Option<Kind>> {
        let path = if path.is_empty() { "." } else { path };
        match self.0.lstat(path.as_bytes()).map_err(sftp_error) {
            Ok(attrs) => Ok(Some(kind(&attrs))),
            Err(Error::Missing) => Ok(None),
            Err(err) => Err(err),
        }
    }

    fn list(&mut self, path: &str) -> RemoteResult<Vec<Entry>> {
        let path = if path.is_empty() { "." } else { path };
        let handle = self.0.opendir(path.as_bytes()).map_err(sftp_error)?;
        let outcome = (|| {
            let mut entries = Vec::new();
            let mut seen = 0usize;
            while let Some(page) = self.0.readdir(&handle).map_err(sftp_error)? {
                if page.is_empty() {
                    return Err(Error::Protocol);
                }
                seen += page.len();
                if seen > DIRECTORY_LIMIT {
                    return Err(Error::Limit);
                }
                for item in page {
                    if let Ok(name) = String::from_utf8(item.filename)
                        && safe_leaf(&name)
                    {
                        entries.push(Entry {
                            name,
                            kind: kind(&item.attrs),
                            size: item.attrs.size,
                        });
                    }
                }
            }
            Ok(entries)
        })();
        let closed = self.0.close(&handle).map_err(sftp_error);
        outcome.and_then(|entries| closed.map(|()| entries))
    }

    fn mkdir(&mut self, path: &str) -> RemoteResult<()> {
        let mut attrs = Attrs::default();
        attrs.permissions = Some(0o700);
        self.0.mkdir(path.as_bytes(), attrs).map_err(sftp_error)
    }

    fn read(&mut self, path: &str, out: &mut dyn Write, limit: u64) -> RemoteResult<()> {
        let handle = self
            .0
            .open(path.as_bytes(), FXF_READ, Attrs::default())
            .map_err(sftp_error)?;
        let outcome = (|| {
            if kind(&self.0.fstat(&handle).map_err(sftp_error)?) != Kind::File {
                return Err(Error::Conflict);
            }
            let mut offset = 0u64;
            while offset < limit {
                let count = (limit - offset).min(CHUNK as u64) as u32;
                let bytes = self.0.read(&handle, offset, count).map_err(sftp_error)?;
                if bytes.is_empty() {
                    break;
                }
                if bytes.len() > count as usize {
                    return Err(Error::Protocol);
                }
                out.write_all(&bytes).map_err(|_| Error::LocalIo)?;
                offset += bytes.len() as u64;
            }
            Ok(())
        })();
        let closed = self.0.close(&handle).map_err(sftp_error);
        outcome.and(closed)
    }

    fn upload(&mut self, path: &str, file: &mut dyn Read) -> RemoteResult<()> {
        let mut attrs = Attrs::default();
        attrs.permissions = Some(0o600);
        let handle = self
            .0
            .open(path.as_bytes(), FXF_WRITE | FXF_CREAT | FXF_EXCL, attrs)
            .map_err(sftp_error)?;
        let outcome = (|| {
            let mut buf = [0u8; CHUNK];
            let mut offset = 0;
            loop {
                let size = match file.read(&mut buf) {
                    Ok(0) => break,
                    Ok(size) => size,
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(_) => return Err(Error::LocalIo),
                };
                self.0
                    .write(&handle, offset, &buf[..size])
                    .map_err(sftp_error)?;
                offset = offset.checked_add(size as u64).ok_or(Error::Limit)?;
            }
            Ok(())
        })();
        let closed = self.0.close(&handle).map_err(sftp_error);
        outcome.and(closed)
    }

    fn rename(&mut self, from: &str, to: &str) -> RemoteResult<()> {
        // SFTP v3 RENAME fails when the new path already exists.
        self.0
            .rename(from.as_bytes(), to.as_bytes())
            .map_err(sftp_error)
    }

    fn remove(&mut self, path: &str) -> RemoteResult<()> {
        self.0.remove(path.as_bytes()).map_err(sftp_error)
    }
}
