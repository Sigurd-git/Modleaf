use anyhow::{Result, anyhow, ensure};
use percent_encoding::percent_decode_str;
use sha2::{Digest, Sha256};
use url::{Host, Url};
use uuid::Uuid;

pub(super) struct Addresses {
    pub endpoint: Url,
    pub collections: Vec<Url>,
    pub base: Url,
    pub identity: String,
}

impl Addresses {
    pub fn new(endpoint: &str, username: &str, root: &str, directory: &str) -> Result<Self> {
        let endpoint = endpoint.trim();
        ensure!(
            !endpoint.chars().any(char::is_control)
                && !endpoint.contains('\\')
                && !endpoint.contains(['?', '#']),
            "invalid WebDAV endpoint"
        );
        let (scheme, tail) = endpoint
            .split_once("://")
            .ok_or_else(|| anyhow!("invalid WebDAV endpoint"))?;
        let (authority, raw_path) = tail.split_at(tail.find('/').unwrap_or(tail.len()));
        ensure!(
            !authority.is_empty() && !authority.contains('@'),
            "invalid WebDAV endpoint"
        );
        for part in raw_path.split('/') {
            let decoded = percent_decode_str(part)
                .decode_utf8()
                .map_err(|_| anyhow!("invalid WebDAV endpoint path"))?;
            ensure!(
                decoded != "."
                    && decoded != ".."
                    && !decoded.contains(['/', '\\'])
                    && !decoded.chars().any(char::is_control),
                "unsafe WebDAV endpoint path"
            );
        }
        let mut legacy_authority = authority.to_string();
        if !authority.is_ascii() {
            let parsed = Url::parse(endpoint).map_err(|_| anyhow!("invalid WebDAV endpoint"))?;
            let port = authority.rsplit_once(':').map(|(_, value)| value);
            let host = parsed
                .host_str()
                .ok_or_else(|| anyhow!("invalid WebDAV endpoint"))?;
            legacy_authority = if let Some(port) = port {
                format!("{host}:{port}")
            } else {
                host.to_string()
            };
        }
        let mut legacy = format!(
            "{scheme}://{legacy_authority}{}",
            encode_path(raw_path, true)
        );
        let mut endpoint = Url::parse(&legacy).map_err(|_| anyhow!("invalid WebDAV endpoint"))?;
        ensure!(
            !has_user_info(&endpoint)
                && endpoint.host().is_some()
                && (endpoint.scheme() == "https"
                    || (endpoint.scheme() == "http" && private(&endpoint, authority))),
            "WebDAV requires HTTPS outside trusted local addresses"
        );
        // Ask for the collection spelling directly. Some DAV servers
        // redirect the bare path to its slash-suffixed directory URL.
        if !endpoint.path().ends_with('/') {
            endpoint
                .path_segments_mut()
                .map_err(|_| anyhow!("invalid WebDAV endpoint path"))?
                .push("");
        }
        let root = root.trim_matches('/');
        let mut parts = if root.is_empty() {
            Vec::new()
        } else {
            components(root)?
        };
        parts.extend(components(directory)?);
        parts.push("harborleaf-v1");
        ensure!(parts.len() <= 32, "archive directory is too deeply nested");
        let mut collections = Vec::with_capacity(parts.len());
        for part in parts {
            if !legacy.ends_with('/') {
                legacy.push('/');
            }
            legacy.push_str(&encode_path(part, false));
            legacy.push('/');
            collections.push(
                Url::parse(&legacy).map_err(|_| anyhow!("invalid WebDAV archive directory"))?,
            );
        }
        let base = collections
            .last()
            .cloned()
            .ok_or_else(|| anyhow!("invalid WebDAV archive directory"))?;
        let mut hash = Sha256::new();
        hash.update(legacy.as_bytes());
        hash.update([0]);
        hash.update(username.as_bytes());
        let identity = format!("{:x}", hash.finalize());
        Ok(Self {
            endpoint,
            collections,
            base,
            identity,
        })
    }
}

// Foundation keeps the spelling of URL authority, previously encoded path
// octets, and repeated path separators in URL.absoluteString. New path
// components are encoded using Foundation's path character set.
fn encode_path(path: &str, preserve_escapes: bool) -> String {
    let mut out = String::new();
    let mut bytes = path.bytes().peekable();
    while let Some(byte) = bytes.next() {
        if preserve_escapes && byte == b'%' {
            let mut lookahead = bytes.clone();
            if lookahead.next().is_some_and(|b| b.is_ascii_hexdigit())
                && lookahead.next().is_some_and(|b| b.is_ascii_hexdigit())
            {
                out.push('%');
                out.push(char::from(bytes.next().expect("validated hex pair")));
                out.push(char::from(bytes.next().expect("validated hex pair")));
                continue;
            }
        }
        if byte.is_ascii_alphanumeric()
            || b"-._~!$&'()*+,;=:@".contains(&byte)
            || (preserve_escapes && byte == b'/')
        {
            out.push(char::from(byte));
        } else {
            use std::fmt::Write;
            write!(out, "%{byte:02X}").expect("write to String");
        }
    }
    out
}

fn components(path: &str) -> Result<Vec<&str>> {
    let parts: Vec<_> = path.split('/').collect();
    ensure!(
        parts.iter().all(|part| !part.is_empty()
            && !part.starts_with('.')
            && !part.contains('\\')
            && !part.chars().any(char::is_control)),
        "invalid WebDAV archive directory"
    );
    Ok(parts)
}

fn private(url: &Url, authority: &str) -> bool {
    let raw_host = if let Some((_, suffix)) = authority.split_once(']') {
        &authority[..authority.len() - suffix.len()]
    } else {
        authority.split(':').next().unwrap_or_default()
    };
    match url.host() {
        Some(Host::Domain("localhost")) => raw_host.eq_ignore_ascii_case("localhost"),
        Some(Host::Ipv6(ip)) => ip.is_loopback() && raw_host == "[::1]",
        Some(Host::Ipv4(ip)) => {
            let [a, b, _, _] = ip.octets();
            raw_host == ip.to_string()
                && (ip.is_loopback() || ip.is_private() || a == 100 && (64..=127).contains(&b))
        }
        _ => false,
    }
}

pub(super) fn has_user_info(url: &Url) -> bool {
    !url.username().is_empty() || url.password().is_some()
}

pub(super) fn trailing_slash_redirect(url: &Url, location: &str) -> Option<Url> {
    if location.contains('\\') || location.chars().any(char::is_control) {
        return None;
    }
    let target = url.join(location).ok()?;
    let slash_only = if let Some(bare) = url.path().strip_suffix('/') {
        !bare.ends_with('/') && target.path() == bare
    } else {
        target.path().strip_suffix('/') == Some(url.path())
    };
    (slash_only
        && target.scheme() == url.scheme()
        && target.origin() == url.origin()
        && !has_user_info(&target)
        && target.query().is_none()
        && target.fragment().is_none())
    .then_some(target)
}

pub(super) fn append(base: &Url, part: &str, directory: bool) -> Result<Url> {
    let mut url = base.clone();
    {
        let mut path = url
            .path_segments_mut()
            .map_err(|_| anyhow!("invalid WebDAV archive directory"))?;
        path.pop_if_empty().push(part);
        if directory {
            path.push("");
        }
    }
    Ok(url)
}

#[derive(Clone, Copy)]
pub(super) enum Key<'a> {
    Record,
    Object(&'a str),
}

impl Key<'_> {
    pub fn folder(self) -> &'static str {
        match self {
            Self::Record => "records",
            Self::Object(_) => "objects",
        }
    }
}

pub(super) fn valid_hash(hash: &str) -> bool {
    hash.len() == 64
        && hash
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
}

pub(super) fn check_public_key(key: &str) -> Result<Key<'_>> {
    if let Some(file) = key.strip_prefix("records/") {
        if let Some(id) = file
            .strip_suffix(".json")
            .or_else(|| file.strip_suffix(".codex-zstd"))
            && id.len() == 36
            && Uuid::try_parse(id).is_ok()
        {
            return Ok(Key::Record);
        }
    } else if let Some(hash) = key
        .strip_prefix("objects/")
        .and_then(|file| file.strip_suffix(".bin"))
        && valid_hash(hash)
    {
        return Ok(Key::Object(hash));
    }
    Err(anyhow!("invalid archive key"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn collection_redirect_keeps_the_origin_and_changes_only_one_trailing_slash() {
        let url = Url::parse("https://host.invalid/dav/").unwrap();
        let bare = trailing_slash_redirect(&url, "/dav").unwrap();
        assert_eq!(trailing_slash_redirect(&bare, "/dav/"), Some(url.clone()));
        for location in [
            "http://host.invalid/dav",
            "https://other.invalid/dav",
            "https://host.invalid:444/dav",
            "https://user:password@host.invalid/dav",
            "/dav?secret=true",
            "/dav#private-fragment",
            "/dav//",
            "/elsewhere/",
        ] {
            assert!(trailing_slash_redirect(&url, location).is_none());
        }
    }

    #[test]
    fn foundation_identity_retains_authority_and_component_encoding() {
        // URL.absoluteString output captured with these synthetic values
        // from Foundation.URL.appendPathComponent(isDirectory: true).
        for (endpoint, root, dir, username, legacy) in [
            (
                "HTTPS://ExAmPle.Test:443/dav",
                "/root/",
                "a b?#[]!@:$&()*+=,;~_％",
                "USER",
                "HTTPS://ExAmPle.Test:443/dav/root/a%20b%3F%23%5B%5D!@:$&()*+=,;~_%EF%BC%85/harborleaf-v1/",
            ),
            (
                "https://example.test/a//",
                "",
                "a%2Fb",
                "",
                "https://example.test/a//a%252Fb/harborleaf-v1/",
            ),
            (
                "https://example.test/你好",
                "/领域",
                "Harborleaf-Archive",
                "ai",
                "https://example.test/%E4%BD%A0%E5%A5%BD/%E9%A2%86%E5%9F%9F/Harborleaf-Archive/harborleaf-v1/",
            ),
            (
                "http://[::1]:8160/dav",
                "",
                "Harborleaf-Archive",
                "",
                "http://[::1]:8160/dav/Harborleaf-Archive/harborleaf-v1/",
            ),
        ] {
            let expected = format!(
                "{:x}",
                Sha256::digest(format!("{legacy}\0{username}").as_bytes())
            );
            assert_eq!(
                Addresses::new(endpoint, username, root, dir)
                    .unwrap()
                    .identity,
                expected
            );
        }
    }

    #[test]
    fn rejects_credentials_redirectable_plaintext_and_ambiguous_paths() {
        for endpoint in [
            "http://remote.test/dav",
            "http://203.0.113.12/dav",
            "https://user:pw@test.invalid/dav",
            "https://@test.invalid/dav",
            "https://test.invalid/dav?x=2",
            "https://test.invalid/%2e%2e",
            "https://test.invalid/dav%2Fprivate",
        ] {
            assert!(Addresses::new(endpoint, "", "", "Harborleaf-Archive").is_err());
        }
        for key in [
            "records/../secrets.json",
            "objects/pending-bogus",
            "records/%2Fsecret.json",
            "objects/a/b.bin",
        ] {
            assert!(check_public_key(key).is_err());
        }
    }
}
