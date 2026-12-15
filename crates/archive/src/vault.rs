use crate::{files as fs, *};
use anyhow::{Context, Result, ensure};
use leaf_archive_dav::Dav;
use leaf_archive_stream::{Monitor, Phase};
use leaf_archive_transfer::{Config, Transfer};
use serde::{Deserialize, Serialize};
use std::{
    io::{Read, Write},
    path::{Path, PathBuf},
};
use tempfile::NamedTempFile;

#[derive(Clone, Debug, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(default)]
pub struct Network {
    pub endpoint: String,
    pub username: String,
    pub root: String,
    pub known_hosts: Option<PathBuf>,
    pub key_file: Option<PathBuf>,
}
impl Network {
    pub fn web(&self) -> bool {
        self.endpoint.starts_with("https://") || self.endpoint.starts_with("http://")
    }
    pub fn identity(&self, directory: &str) -> Result<String> {
        let endpoint = url::Url::parse(&self.endpoint).context("请输入带协议的服务器地址")?;
        ensure!(
            endpoint.has_host()
                && endpoint.username().is_empty()
                && endpoint.password().is_none()
                && endpoint.query().is_none()
                && endpoint.fragment().is_none(),
            "服务器地址不能包含账号、密码、参数或片段"
        );
        ensure!(
            parts(directory).is_some()
                && !self
                    .username
                    .chars()
                    .chain(self.root.chars())
                    .any(char::is_control),
            "请检查远程目录或用户名"
        );
        if self.web() {
            return Ok(
                Dav::connect(&self.endpoint, &self.username, "", &self.root, directory)?.identity(),
            );
        }
        ensure!(
            matches!(endpoint.scheme(), "sftp" | "ftp" | "ftps")
                && matches!(endpoint.path(), "" | "/"),
            "FTP、FTPS 或 SFTP 的文件夹请写在远程目录中"
        );
        let ftps = endpoint.scheme() == "ftps";
        let raw = if ftps {
            self.endpoint.replacen("ftps://", "ftp://", 1)
        } else {
            self.endpoint.clone()
        };
        Ok(sha([
            if endpoint.scheme() == "sftp" {
                "sftp"
            } else {
                "ftp"
            },
            &raw,
            &self.username,
            &self.root,
            if ftps { "true" } else { "false" },
            directory,
        ]
        .join("\0")))
    }
    pub fn connect(&self, dir: &str, target: &str, secret: &str) -> Result<Box<dyn Store>> {
        ensure!(
            self.identity(dir)? == target,
            "服务器和归档目标不匹配，请重新连接原目标"
        );
        if self.web() {
            return Ok(Box::new(Dav::connect(
                &self.endpoint,
                &self.username,
                secret,
                &self.root,
                dir,
            )?));
        }
        Ok(Box::new(Transfer::connect(
            self.transfer_config(dir, target),
            secret,
        )?))
    }
    fn transfer_config(&self, dir: &str, target: &str) -> Config {
        Config {
            endpoint: self.endpoint.clone(),
            username: self.username.clone(),
            root: self.root.clone(),
            directory: dir.into(),
            identity: target.into(),
            known_hosts: self.known_hosts.clone(),
            key_file: self.key_file.clone(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum Backend {
    Folder { vault: PathBuf },
    Server { connection: Network },
}
impl Backend {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Folder { .. } => "文件夹",
            Self::Server { connection } if connection.web() => "WebDAV",
            Self::Server { connection } if connection.endpoint.starts_with("sftp:") => "SFTP",
            Self::Server { connection } if connection.endpoint.starts_with("ftps:") => "FTPS",
            Self::Server { .. } => "FTP",
        }
    }
    pub fn direct(&self) -> bool {
        matches!(self, Self::Server { .. })
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Profile {
    pub label: String,
    pub target: String,
    pub backend: Backend,
    pub policy: Policy,
}
impl Profile {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            valid_sha(&self.target)
                && !self.label.trim().is_empty()
                && self.label.len() <= 255
                && !self.label.chars().any(char::is_control),
            "归档名称或标识无效"
        );
        self.policy.validate()?;
        match &self.backend {
            Backend::Server { connection } => ensure!(
                connection.identity(&self.policy.directory)? == self.target,
                "连接与已有归档不符"
            ),
            Backend::Folder { vault } => {
                fs::absolute(vault)?;
            }
        }
        Ok(())
    }
    pub fn folder(label: String, base: &Path, policy: Policy) -> Result<Self> {
        policy.validate()?;
        let base = fs::absolute(base)?;
        fs::directory(&base, false).context("请选择已经存在的目录")?;
        let vault = base.join(&policy.directory);
        fs::directory(&vault, true)?;
        let marker = vault.join(".modleaf-vault");
        let id = if let Some(bytes) = fs::absent(fs::small(&marker, 64))? {
            String::from_utf8(bytes)?
        } else {
            ensure!(
                fs::list(&vault)?
                    .iter()
                    .all(|p| p.file_name().is_some_and(|s| s == ".DS_Store")),
                "目录里已有其他文件，请选择空目录或已有的 Modleaf 归档目录"
            );
            let id = sha(new_id());
            fs::write(&marker, id.as_bytes(), false)?;
            id
        };
        let p = Self {
            label,
            target: id,
            backend: Backend::Folder { vault },
            policy,
        };
        p.validate()?;
        Ok(p)
    }
    pub fn server(label: String, connection: Network, policy: Policy) -> Result<Self> {
        let p = Self {
            label,
            target: connection.identity(&policy.directory)?,
            backend: Backend::Server { connection },
            policy,
        };
        p.validate()?;
        Ok(p)
    }
    /// Test the configured destination without listing user content, writing a marker
    /// or creating remote folders. True means the manifest directory already exists.
    pub fn probe(&self, secret: &str) -> Result<bool> {
        self.validate()?;
        match &self.backend {
            Backend::Server { connection: n } if n.web() => Dav::connect(
                &n.endpoint,
                &n.username,
                secret,
                &n.root,
                &self.policy.directory,
            )?
            .probe(),
            Backend::Server { connection: n } => Transfer::connect(
                n.transfer_config(&self.policy.directory, &self.target),
                secret,
            )?
            .probe(),
            Backend::Folder { vault } => {
                self.open(secret)?;
                let records = vault.join("records");
                Ok(fs::absent(fs::directory(&records, false))?.is_some())
            }
        }
    }
    pub fn open(&self, secret: &str) -> Result<Box<dyn Store>> {
        self.validate()?;
        match &self.backend {
            Backend::Folder { vault } => Ok(Box::new(Folder::open(vault, &self.target)?)),
            Backend::Server { connection } => {
                connection.connect(&self.policy.directory, &self.target, secret)
            }
        }
    }
}

pub trait Store {
    fn prepare(&mut self) -> Result<()>;
    fn manifests(&mut self) -> Result<Vec<String>>;
    fn contains(&mut self, key: &str, size: u64) -> Result<bool>;
    fn get(&mut self, key: &str, to: &mut dyn Write, limit: u64) -> Result<()>;
    fn put(&mut self, key: &str, from: &Path, hash: &str, size: u64) -> Result<()>;
    fn put_tracked(
        &mut self,
        key: &str,
        from: &Path,
        hash: &str,
        size: u64,
        _monitor: Monitor,
    ) -> Result<()> {
        self.put(key, from, hash, size)
    }
    fn independent(&self) -> bool {
        false
    }
}
macro_rules! remote {
    ($t:ty) => {
        impl Store for $t {
            fn prepare(&mut self) -> Result<()> {
                <$t>::prepare(self)
            }
            fn manifests(&mut self) -> Result<Vec<String>> {
                <$t>::manifests(self)?
                    .into_iter()
                    .map(|s| {
                        let n = s.strip_prefix("records/").unwrap_or(&s);
                        ensure!(manifest_name(n), "非法的远程清单名");
                        Ok(format!("records/{n}"))
                    })
                    .collect()
            }
            fn contains(&mut self, k: &str, s: u64) -> Result<bool> {
                <$t>::contains(self, k, s)
            }
            fn get(&mut self, k: &str, w: &mut dyn Write, l: u64) -> Result<()> {
                <$t>::get(self, k, w, l)
            }
            fn put(&mut self, k: &str, p: &Path, h: &str, s: u64) -> Result<()> {
                <$t>::put(self, k, p, h, s)
            }
            fn put_tracked(
                &mut self,
                key: &str,
                from: &Path,
                hash: &str,
                size: u64,
                monitor: Monitor,
            ) -> Result<()> {
                <$t>::put_tracked(self, key, from, hash, size, monitor)
            }
            fn independent(&self) -> bool {
                true
            }
        }
    };
}
remote!(Dav);
remote!(Transfer);

pub(crate) struct Folder {
    vault: PathBuf,
    target: String,
}
impl Folder {
    pub fn open(vault: &Path, target: &str) -> Result<Self> {
        let f = Self {
            vault: fs::absolute(vault)?,
            target: target.into(),
        };
        f.check()?;
        Ok(f)
    }
    fn check(&self) -> Result<()> {
        fs::directory(&self.vault, false).context("归档目录不可用，请先挂载原来的磁盘")?;
        ensure!(
            fs::small(&self.vault.join(".modleaf-vault"), 64)? == self.target.as_bytes(),
            "磁盘身份不符，已停止读写"
        );
        Ok(())
    }
    fn path(&self, k: &str) -> Result<PathBuf> {
        self.check()?;
        let (group, file) = k.split_once('/').context("无效的对象位置")?;
        ensure!(
            match group {
                "records" => manifest_name(file),
                "objects" => file.strip_suffix(".bin").is_some_and(valid_sha),
                _ => false,
            },
            "未知的归档文件名"
        );
        Ok(self.vault.join(k))
    }
}
impl Store for Folder {
    fn prepare(&mut self) -> Result<()> {
        self.check()?;
        for name in ["records", "objects"] {
            fs::directory(&self.vault.join(name), true)?;
        }
        Ok(())
    }
    fn manifests(&mut self) -> Result<Vec<String>> {
        self.check()?;
        let mut names = Vec::new();
        for p in fs::list(&self.vault.join("records"))? {
            let file = fs::filename(&p)?;
            if manifest_name(file) {
                names.push(format!("records/{file}"))
            }
        }
        Ok(names)
    }
    fn contains(&mut self, k: &str, size: u64) -> Result<bool> {
        let path = self.path(k)?;
        if let Some(s) = fs::maybe(&path)? {
            ensure!(s.size == size, "现有对象的长度与记录不一致");
            Ok(true)
        } else {
            Ok(false)
        }
    }
    fn get(&mut self, k: &str, to: &mut dyn Write, limit: u64) -> Result<()> {
        let path = self.path(k)?;
        let file = fs::open(&path)?;
        let before = Stamp::of(&file.metadata()?);
        ensure!(before.size <= limit, "对象大于清单记录");
        ensure!(
            std::io::copy(&mut (&file).take(limit.saturating_add(1)), to)? == before.size
                && before == Stamp::of(&file.metadata()?)
                && before == fs::stamp(&path)?,
            "对象在读取中发生变化"
        );
        Ok(())
    }
    fn put(&mut self, k: &str, from: &Path, hash: &str, size: u64) -> Result<()> {
        self.put_tracked(k, from, hash, size, Monitor::default())
    }
    fn put_tracked(
        &mut self,
        k: &str,
        from: &Path,
        hash: &str,
        size: u64,
        monitor: Monitor,
    ) -> Result<()> {
        let path = self.path(k)?;
        if !self.contains(k, size)? {
            let mut temp = NamedTempFile::new_in(path.parent().unwrap())?;
            let stamp = fs::stamp(from)?;
            ensure!(
                stamp.size == size
                    && fs::copy_hash(from, &stamp, temp.as_file_mut(), |n| Ok(
                        monitor.notify(Phase::Upload, n)?
                    ))? == hash,
                "暂存文件校验失败"
            );
            temp.as_file().sync_all()?;
            self.check()?;
            if let Err(e) = temp.persist_noclobber(&path)
                && e.error.kind() != std::io::ErrorKind::AlreadyExists
            {
                return Err(e.into());
            }
        }
        let stamp = fs::stamp(&path)?;
        ensure!(
            stamp.size == size
                && fs::copy_hash(&path, &stamp, &mut std::io::sink(), |n| Ok(
                    monitor.notify(Phase::Verify, n)?
                ))? == hash,
            "已有对象内容冲突，未覆盖"
        );
        Ok(())
    }
}
