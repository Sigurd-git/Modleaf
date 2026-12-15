//! Append-only Harborleaf v1 WebDAV archives.
//!
//! WebDAV access uses the caller's account directly. Only an operation's
//! random staging paths are written with PUT or removed with DELETE.

mod address;
mod index;
#[cfg(test)]
mod tls_test;
mod transport;

use address::{Addresses, Key, append, check_public_key};
use anyhow::{Result, anyhow, bail, ensure};
use base64::Engine as _;
use leaf_archive_stream::{Monitor, Phase};
use reqwest::{
    Method, StatusCode,
    blocking::{Body, Client, RequestBuilder, Response},
    header::{
        ACCEPT_ENCODING, AUTHORIZATION, CACHE_CONTROL, CONTENT_ENCODING, CONTENT_LENGTH,
        CONTENT_TYPE, HeaderValue, IF_NONE_MATCH, LOCATION,
    },
    redirect::Policy,
};
use sha2::{Digest, Sha256};
use std::{
    fs::{File, OpenOptions},
    io::{self, Read, Write},
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    path::Path,
    sync::Arc,
    time::{Duration, Instant},
};
use url::Url;
use uuid::Uuid;
use zeroize::Zeroizing;

const DAV_PROPERTIES: &str = r#"<?xml version="1.0"?><propfind xmlns="DAV:"><prop><resourcetype/><getcontentlength/></prop></propfind>"#;
const DAV_COLLECTION_PROPERTY: &str =
    r#"<?xml version="1.0"?><propfind xmlns="DAV:"><prop><resourcetype/></prop></propfind>"#;
const XML_LIMIT: u64 = 32 * 1024 * 1024;
const PROBE_XML_LIMIT: u64 = 64 * 1024;
const PROBE_TIMEOUT: Duration = Duration::from_secs(8);
const PROPFIND_TIMEOUT: Duration = Duration::from_secs(75);
const REDIRECT_LIMIT: usize = 5;

pub struct Dav {
    addresses: Addresses,
    client: Client,
    authorization: Option<HeaderValue>,
    prepared: bool,
    monitor: Monitor,
}

impl Dav {
    /// Validate and construct a connection without contacting the endpoint.
    pub fn connect(
        endpoint: &str,
        username: &str,
        password: &str,
        root: &str,
        directory: &str,
    ) -> Result<Self> {
        let addresses = Addresses::new(endpoint, username, root, directory)?;
        ensure!(
            !username.contains(':')
                && !username.chars().any(char::is_control)
                && !password.chars().any(char::is_control),
            "invalid WebDAV account"
        );
        let authorization = if username.is_empty() && password.is_empty() {
            None
        } else {
            let credentials = Zeroizing::new(format!("{username}:{password}"));
            let encoded = Zeroizing::new(
                base64::engine::general_purpose::STANDARD.encode(credentials.as_bytes()),
            );
            let value = Zeroizing::new(format!("Basic {}", encoded.as_str()));
            let mut value = HeaderValue::from_str(value.as_str())
                .map_err(|_| anyhow!("invalid WebDAV account"))?;
            value.set_sensitive(true);
            Some(value)
        };
        let client = client_builder()
            .build()
            .map_err(|_| anyhow!("could not initialize WebDAV HTTP client"))?;
        Ok(Self {
            addresses,
            client,
            authorization,
            prepared: false,
            monitor: Monitor::default(),
        })
    }

    /// The original Swift Harborleaf v1 target hash for the same settings.
    pub fn identity(&self) -> String {
        self.addresses.identity.clone()
    }

    /// Check the endpoint and archive records collection with Depth: 0.
    /// A missing records collection returns false. No collections are created.
    pub fn probe(&self) -> Result<bool> {
        let deadline = Instant::now() + PROBE_TIMEOUT;
        if !self.check_collection(&self.addresses.endpoint, deadline)? {
            return Err(status_error("PROPFIND", StatusCode::NOT_FOUND));
        }
        let records = append(&self.addresses.base, "records", true)?;
        self.check_collection(&records, deadline)
    }

    /// Create the archive collections and verify that MOVE cannot overwrite.
    pub fn prepare(&mut self) -> Result<()> {
        self.prepared = false;
        ensure!(
            self.collection_exists(&self.addresses.endpoint)?,
            "WebDAV endpoint collection does not exist"
        );
        for url in self.addresses.collections.iter().cloned().chain(
            ["objects", "records"]
                .map(|folder| append(&self.addresses.base, folder, true))
                .into_iter()
                .collect::<Result<Vec<_>>>()?,
        ) {
            self.mkdir(&url)?;
        }
        self.check_move()?;
        self.prepared = true;
        Ok(())
    }

    /// List immediate, successful DAV records in deterministic order.
    pub fn manifests(&mut self) -> Result<Vec<String>> {
        let folder = append(&self.addresses.base, "records", true)?;
        let rows = self.propfind(&folder, "1")?;
        let mut paths = std::collections::BTreeSet::new();
        for row in rows {
            if row.collection || !row.success {
                continue;
            }
            if let Some(file) = index::child_name(&folder, &row.href) {
                let key = format!("records/{file}");
                if check_public_key(&key).is_ok() {
                    paths.insert(key);
                }
            }
        }
        Ok(paths.into_iter().collect())
    }

    /// Check the file's reported size. This is a metadata check when the
    /// server supplies a content length. Use put to verify an existing digest.
    pub fn contains(&mut self, key: &str, size: u64) -> Result<bool> {
        let url = self.public_url(key)?;
        let response = self.send(
            self.request(Method::HEAD, url.clone(), true)
                .timeout(Duration::from_secs(75)),
            "HEAD",
        )?;
        match response.status() {
            StatusCode::OK => {
                check_encoding(&response)?;
                if let Some(length) = length(&response)? {
                    return Ok(length == size);
                }
            }
            StatusCode::NOT_FOUND => return Ok(false),
            StatusCode::METHOD_NOT_ALLOWED | StatusCode::NOT_IMPLEMENTED => {}
            status if status.is_redirection() => {}
            status => return Err(status_error("HEAD", status)),
        }
        drop(response);
        let response = self.download_response(url)?;
        if response.status() == StatusCode::NOT_FOUND {
            return Ok(false);
        }
        expect_download(&response)?;
        if let Some(length) = length(&response)? {
            return Ok(length == size);
        }
        let mut count = 0u64;
        let mut buf = [0; 32768];
        let mut response = response;
        loop {
            let n = response
                .read(&mut buf)
                .map_err(|_| anyhow!("could not read WebDAV download"))?;
            count = count.saturating_add(n as u64);
            if count > size || n == 0 {
                return Ok(count == size);
            }
        }
    }

    /// Download no more than limit bytes. A failed operation can leave
    /// partial bytes in the caller's writer, so commit the output on success.
    pub fn get(&mut self, key: &str, to: &mut dyn Write, limit: u64) -> Result<()> {
        let response = self.download_response(self.public_url(key)?)?;
        read_bounded(response, to, limit).map(|_| ())
    }

    pub fn put_tracked(
        &mut self,
        key: &str,
        from: &Path,
        sha: &str,
        size: u64,
        monitor: Monitor,
    ) -> Result<()> {
        self.monitor = monitor;
        let result = self.put(key, from, sha, size);
        self.monitor = Monitor::default();
        result
    }

    /// Publish a verified file with MOVE Overwrite:F. Matching existing
    /// bytes are accepted, and different existing bytes are left untouched.
    pub fn put(&mut self, key: &str, from: &Path, sha: &str, size: u64) -> Result<()> {
        let validated = check_public_key(key)?;
        ensure!(address::valid_hash(sha), "invalid archive SHA-256");
        if let Key::Object(hash) = validated {
            ensure!(
                hash == sha,
                "object key does not match the expected SHA-256"
            );
        }
        let final_url = self.public_url(key)?;
        if self.verify(&final_url, sha, size)? {
            return Ok(());
        }
        if !self.prepared {
            self.prepare()?;
        }
        // Open the actual descriptor without following a final symlink.
        let mut open = OpenOptions::new();
        open.read(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            open.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
        }
        let file: File = open
            .open(from)
            .map_err(|_| anyhow!("could not open archive source"))?;
        let metadata = file
            .metadata()
            .map_err(|_| anyhow!("could not inspect archive source"))?;
        ensure!(
            metadata.is_file() && metadata.len() == size,
            "archive source size or type changed"
        );

        let stage = self.stage(validated.folder())?;
        let reader = self.monitor.stream(file, Phase::Upload, size)?;
        // An unknown PUT outcome never authorizes deleting an existing name.
        // A server may retain a private staging object after an interruption.
        self.upload(&stage, Body::sized(reader, size))?;
        let result = (|| {
            ensure!(
                self.verify(&stage, sha, size)?,
                "staged WebDAV object is missing"
            );
            let move_result = self.publish(&stage, &final_url);
            // A lost reply, or a parallel writer of identical bytes, can
            // leave the destination fully committed despite a failed MOVE.
            if self.verify(&final_url, sha, size)? {
                return Ok(());
            }
            move_result?;
            bail!("published WebDAV object is missing")
        })();
        self.clean(&stage);
        result
    }

    fn public_url(&self, key: &str) -> Result<Url> {
        let parsed = check_public_key(key)?;
        let (_, file) = key
            .split_once('/')
            .ok_or_else(|| anyhow!("invalid archive key"))?;
        append(
            &append(&self.addresses.base, parsed.folder(), true)?,
            file,
            false,
        )
    }

    fn stage(&self, folder: &str) -> Result<Url> {
        append(
            &append(&self.addresses.base, folder, true)?,
            &format!("pending-{}", Uuid::new_v4()),
            false,
        )
    }

    fn request(&self, method: Method, url: Url, authorize: bool) -> RequestBuilder {
        let mut request = self
            .client
            .request(method, url)
            .header(CACHE_CONTROL, "no-cache")
            .header(ACCEPT_ENCODING, "identity");
        if authorize && let Some(value) = &self.authorization {
            request = request.header(AUTHORIZATION, value.clone());
        }
        request
    }

    fn send(&self, request: RequestBuilder, method: &'static str) -> Result<Response> {
        request
            .send()
            .map_err(|error| transport::send_error(method, &error))
    }

    fn download_response(&self, mut url: Url) -> Result<Response> {
        for step in 0..=REDIRECT_LIMIT {
            let response = self.send(self.request(Method::GET, url.clone(), step == 0), "GET")?;
            if !matches!(response.status().as_u16(), 301 | 302 | 303 | 307 | 308) {
                return Ok(response);
            }
            ensure!(step < REDIRECT_LIMIT, "too many WebDAV download redirects");
            let location = response
                .headers()
                .get(LOCATION)
                .and_then(|value| value.to_str().ok())
                .ok_or_else(|| anyhow!("invalid WebDAV download redirect"))?;
            let target = url
                .join(location)
                .map_err(|_| anyhow!("invalid WebDAV download redirect"))?;
            ensure!(
                target.scheme() == "https"
                    && !address::has_user_info(&target)
                    && target.fragment().is_none(),
                "unsafe WebDAV download redirect"
            );
            url = target;
        }
        bail!("too many WebDAV download redirects")
    }

    fn propfind_request(
        &self,
        url: &Url,
        depth: &'static str,
        properties: &'static str,
        deadline: Instant,
    ) -> Result<Response> {
        let send = |target: &Url| {
            let timeout = deadline.saturating_duration_since(Instant::now());
            if timeout.is_zero() {
                return Err(transport::failed("PROPFIND", transport::TIMEOUT));
            }
            self.send(
                self.request(method(b"PROPFIND"), target.clone(), true)
                    .header("Depth", depth)
                    .header(CONTENT_TYPE, "application/xml; charset=utf-8")
                    .timeout(timeout)
                    .body(properties),
                "PROPFIND",
            )
        };
        let response = send(url)?;
        if let Some(target) = collection_redirect(url, &response) {
            drop(response);
            return send(&target);
        }
        Ok(response)
    }

    fn propfind(&self, url: &Url, depth: &'static str) -> Result<Vec<index::Row>> {
        index_response(
            self.propfind_request(
                url,
                depth,
                DAV_PROPERTIES,
                Instant::now() + PROPFIND_TIMEOUT,
            )?,
            XML_LIMIT,
        )
    }

    fn check_collection(&self, url: &Url, deadline: Instant) -> Result<bool> {
        let response = self.propfind_request(url, "0", DAV_COLLECTION_PROPERTY, deadline)?;
        match response.status() {
            StatusCode::NOT_FOUND => return Ok(false),
            StatusCode::MULTI_STATUS => {}
            status => return Err(status_error("PROPFIND", status)),
        }
        let rows = index_response(response, PROBE_XML_LIMIT)?;
        let [row] = rows.as_slice() else {
            bail!("WebDAV collection response did not describe the requested path");
        };
        ensure!(
            index::same_resource(url, &row.href),
            "WebDAV collection response did not describe the requested path"
        );
        if let Some(status) = row.response_status.filter(|status| !status.is_success()) {
            return if status == StatusCode::NOT_FOUND {
                Ok(false)
            } else {
                Err(status_error("PROPFIND", status))
            };
        }
        ensure!(
            row.success && row.collection,
            "WebDAV path is not an accessible collection"
        );
        Ok(true)
    }

    fn collection_exists(&self, url: &Url) -> Result<bool> {
        self.check_collection(url, Instant::now() + PROPFIND_TIMEOUT)
    }

    fn mkdir(&self, url: &Url) -> Result<()> {
        if self.collection_exists(url)? {
            return Ok(());
        }
        let response = self.send(
            self.request(method(b"MKCOL"), url.clone(), true)
                .timeout(Duration::from_secs(75)),
            "MKCOL",
        )?;
        let status = response.status();
        if status == StatusCode::CREATED {
            return Ok(());
        }
        if matches!(
            status,
            StatusCode::METHOD_NOT_ALLOWED | StatusCode::CONFLICT
        ) && self.collection_exists(url)?
        {
            return Ok(());
        }
        Err(status_error("MKCOL", status))
    }

    fn upload(&self, url: &Url, bytes: Body) -> Result<()> {
        let response = self.send(
            self.request(Method::PUT, url.clone(), true)
                .header(IF_NONE_MATCH, "*")
                .header(CONTENT_TYPE, "application/octet-stream")
                .body(bytes),
            "PUT",
        )?;
        expect_commit(response, "PUT")
    }

    fn move_response(&self, from: &Url, to: &Url) -> Result<Response> {
        self.send(
            self.request(method(b"MOVE"), from.clone(), true)
                .header("Destination", to.as_str())
                .header("Overwrite", "F")
                .timeout(Duration::from_secs(75)),
            "MOVE",
        )
    }

    fn publish(&self, from: &Url, to: &Url) -> Result<()> {
        expect_commit(self.move_response(from, to)?, "MOVE")
    }

    fn verify(&self, url: &Url, sha: &str, size: u64) -> Result<bool> {
        let response = self.download_response(url.clone())?;
        if response.status() == StatusCode::NOT_FOUND {
            return Ok(false);
        }
        let mut hash = Sha256::new();
        let actual = read_bounded(
            response,
            &mut self.monitor.stream(&mut hash, Phase::Verify, size)?,
            size,
        )?;
        ensure!(
            actual == size && format!("{:x}", hash.finalize()) == sha,
            "WebDAV archive object checksum or size did not match"
        );
        Ok(true)
    }

    fn check_move(&self) -> Result<()> {
        let from = self.stage("objects")?;
        let occupied = self.stage("objects")?;
        let empty = self.stage("objects")?;
        let first = b"harborleaf-move-source";
        let second = b"harborleaf-move-destination";
        let mut owned = Vec::new();
        let result = (|| {
            for (url, data) in [(&from, first.as_slice()), (&occupied, second.as_slice())] {
                self.upload(url, Body::from(data.to_vec()))?;
                owned.push(url);
                ensure!(
                    self.verify(url, &digest(data), data.len() as u64)?,
                    "WebDAV MOVE probe could not read its own staging object"
                );
            }
            let collision = self.move_response(&from, &occupied)?.status();
            ensure!(
                matches!(collision.as_u16(), 405 | 409 | 412),
                "WebDAV server did not reject an overwriting MOVE"
            );
            ensure!(
                self.verify(&occupied, &digest(second), second.len() as u64)?
                    && self.verify(&from, &digest(first), first.len() as u64)?,
                "WebDAV server altered a MOVE collision probe"
            );
            self.publish(&from, &empty)?;
            owned.push(&empty);
            ensure!(
                self.verify(&empty, &digest(first), first.len() as u64)?
                    && !self.verify(&from, &digest(first), first.len() as u64)?,
                "WebDAV server could not complete a non-overwriting MOVE"
            );
            Ok(())
        })();
        for url in owned {
            self.clean(url);
        }
        result
    }

    fn clean(&self, url: &Url) {
        let _ = self
            .request(Method::DELETE, url.clone(), true)
            .timeout(Duration::from_secs(15))
            .send();
    }
}

fn method(method: &'static [u8]) -> Method {
    Method::from_bytes(method).expect("static HTTP method")
}

fn collection_redirect(url: &Url, response: &Response) -> Option<Url> {
    if !matches!(response.status().as_u16(), 301 | 302 | 307 | 308) {
        return None;
    }
    let location = response.headers().get(LOCATION)?.to_str().ok()?;
    address::trailing_slash_redirect(url, location)
}

fn client_builder() -> reqwest::blocking::ClientBuilder {
    Client::builder()
        .redirect(Policy::none())
        .no_proxy()
        .no_gzip()
        .no_brotli()
        .no_deflate()
        .no_zstd()
        .connect_timeout(Duration::from_secs(15))
        .timeout(Duration::from_secs(6 * 3600))
        .dns_resolver(Arc::new(transport::SystemResolver))
        .resolve_to_addrs(
            "localhost",
            &[
                SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0),
                SocketAddr::new(IpAddr::V6(Ipv6Addr::LOCALHOST), 0),
            ],
        )
}

fn digest(data: &[u8]) -> String {
    format!("{:x}", Sha256::digest(data))
}

fn status_error(method: &'static str, status: StatusCode) -> anyhow::Error {
    anyhow!("WebDAV {method} returned HTTP {}", status.as_u16())
}

fn expect_commit(response: Response, method: &'static str) -> Result<()> {
    let status = response.status();
    if matches!(status.as_u16(), 200 | 201 | 204) {
        Ok(())
    } else {
        Err(status_error(method, status))
    }
}

fn length(response: &Response) -> Result<Option<u64>> {
    response
        .headers()
        .get(CONTENT_LENGTH)
        .map(|value| {
            value
                .to_str()
                .ok()
                .and_then(|value| value.parse::<u64>().ok())
                .ok_or_else(|| anyhow!("invalid WebDAV content length"))
        })
        .transpose()
}

fn expect_download(response: &Response) -> Result<()> {
    if response.status() != StatusCode::OK {
        return Err(status_error("GET", response.status()));
    }
    check_encoding(response)
}

fn check_encoding(response: &Response) -> Result<()> {
    for value in response.headers().get_all(CONTENT_ENCODING) {
        ensure!(
            value.as_bytes().eq_ignore_ascii_case(b"identity"),
            "unexpected WebDAV content encoding"
        );
    }
    Ok(())
}

fn read_bounded(mut response: Response, writer: &mut dyn Write, limit: u64) -> Result<u64> {
    expect_download(&response)?;
    read_body(&mut response, writer, limit)
}

fn read_body(response: &mut Response, writer: &mut dyn Write, limit: u64) -> Result<u64> {
    if let Some(length) = length(response)? {
        ensure!(length <= limit, "WebDAV response exceeds the size limit");
    }
    let written = io::copy(&mut response.take(limit), writer)
        .map_err(|_| anyhow!("could not copy WebDAV response"))?;
    if written == limit {
        let mut extra = [0; 1];
        ensure!(
            response
                .read(&mut extra)
                .map_err(|_| anyhow!("could not read WebDAV response"))?
                == 0,
            "WebDAV response exceeds the size limit"
        );
    }
    Ok(written)
}

fn index_response(mut response: Response, limit: u64) -> Result<Vec<index::Row>> {
    if response.status() != StatusCode::MULTI_STATUS {
        return Err(status_error("PROPFIND", response.status()));
    }
    check_encoding(&response)?;
    if let Some(length) = length(&response)? {
        ensure!(length <= limit, "WebDAV response exceeds the size limit");
    }
    let mut data = Vec::new();
    response
        .by_ref()
        .take(limit + 1)
        .read_to_end(&mut data)
        .map_err(|error| transport::body_error("PROPFIND", &error))?;
    ensure!(
        data.len() as u64 <= limit,
        "WebDAV response exceeds the size limit"
    );
    index::parse(&data)
}
