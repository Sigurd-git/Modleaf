//! Read a bounded DAV multistatus without resolving external entities.

use anyhow::{Result, anyhow, bail, ensure};
use percent_encoding::percent_decode_str;
use quick_xml::{events::Event, name::ResolveResult, reader::NsReader};
use reqwest::StatusCode;
use url::Url;

#[derive(Default)]
pub(super) struct Row {
    pub href: String,
    pub collection: bool,
    pub success: bool,
    pub response_status: Option<StatusCode>,
}

#[derive(Clone, Copy, PartialEq)]
enum Tag {
    Multi,
    Response,
    Href,
    Status,
    PropStat,
    Prop,
    ResourceType,
    Collection,
    Other,
}

fn tag(local: &[u8], dav: bool) -> Tag {
    if !dav {
        return Tag::Other;
    }
    match local {
        b"multistatus" => Tag::Multi,
        b"response" => Tag::Response,
        b"href" => Tag::Href,
        b"status" => Tag::Status,
        b"propstat" => Tag::PropStat,
        b"prop" => Tag::Prop,
        b"resourcetype" => Tag::ResourceType,
        b"collection" => Tag::Collection,
        _ => Tag::Other,
    }
}

pub(super) fn parse(xml: &[u8]) -> Result<Vec<Row>> {
    use Tag::*;
    let mut reader = NsReader::from_reader(xml);
    reader.config_mut().expand_empty_elements = true;
    let mut stack = Vec::new();
    let mut rows = Vec::new();
    let mut row = Row::default();
    let mut text = String::new();
    let mut saw_root = false;
    let mut successful_properties = false;
    let mut property_status = None;
    let mut property_collection = false;
    loop {
        let (namespace, event) = reader
            .read_resolved_event()
            .map_err(|_| anyhow!("invalid WebDAV XML"))?;
        match event {
            Event::Start(event) => {
                let tag = tag(
                    event.local_name().as_ref(),
                    matches!(namespace, ResolveResult::Bound(ns) if ns.as_ref() == b"DAV:"),
                );
                if stack.is_empty() {
                    ensure!(!saw_root && tag == Multi, "invalid WebDAV XML root");
                    saw_root = true;
                }
                stack.push(tag);
                ensure!(stack.len() <= 32, "WebDAV XML is too deeply nested");
                match stack.as_slice() {
                    [Multi, Response] => {
                        row = Row::default();
                        successful_properties = false;
                    }
                    [Multi, Response, PropStat] => {
                        property_status = None;
                        property_collection = false;
                    }
                    [Multi, Response, Href | Status] | [Multi, Response, PropStat, Status] => {
                        text.clear()
                    }
                    [Multi, Response, PropStat, Prop, ResourceType, Collection] => {
                        property_collection = true
                    }
                    _ => {}
                }
            }
            Event::End(_) => {
                match stack.as_slice() {
                    [Multi, Response, Href] => {
                        ensure!(row.href.is_empty(), "duplicate WebDAV href");
                        row.href = text.trim().to_string();
                    }
                    [Multi, Response, Status] => {
                        ensure!(
                            row.response_status.is_none(),
                            "duplicate WebDAV response status"
                        );
                        row.response_status = Some(status_code(&text)?);
                    }
                    [Multi, Response, PropStat, Status] => {
                        ensure!(
                            property_status.is_none(),
                            "duplicate WebDAV property status"
                        );
                        property_status = Some(status_code(&text)?);
                    }
                    [Multi, Response, PropStat]
                        if property_status.is_some_and(|status| status.is_success()) =>
                    {
                        successful_properties = true;
                        row.collection |= property_collection;
                    }
                    [Multi, Response] => {
                        ensure!(!row.href.is_empty(), "missing WebDAV href");
                        row.success = row.response_status.is_none_or(|status| status.is_success())
                            && successful_properties;
                        rows.push(std::mem::take(&mut row));
                        ensure!(rows.len() <= 100_000, "WebDAV listing has too many entries");
                    }
                    _ => {}
                }
                ensure!(stack.pop().is_some(), "invalid WebDAV XML structure");
            }
            Event::Text(event) if active_text(&stack) => {
                text.push_str(
                    &event
                        .decode()
                        .map_err(|_| anyhow!("invalid WebDAV XML text"))?,
                );
            }
            Event::CData(event) if active_text(&stack) => {
                text.push_str(
                    &event
                        .decode()
                        .map_err(|_| anyhow!("invalid WebDAV XML text"))?,
                );
            }
            Event::GeneralRef(reference) => {
                let name = reference
                    .decode()
                    .map_err(|_| anyhow!("invalid WebDAV XML entity"))?;
                let ch = if let Some(ch) = reference
                    .resolve_char_ref()
                    .map_err(|_| anyhow!("invalid WebDAV XML entity"))?
                {
                    ch
                } else {
                    match name.as_ref() {
                        "amp" => '&',
                        "lt" => '<',
                        "gt" => '>',
                        "quot" => '"',
                        "apos" => '\'',
                        _ => bail!("unsupported entity in WebDAV XML"),
                    }
                };
                if active_text(&stack) {
                    text.push(ch);
                }
            }
            Event::DocType(_) => bail!("document types are not allowed in WebDAV XML"),
            Event::Eof => break,
            _ => {}
        }
        ensure!(
            text.len() <= 16 * 1024,
            "WebDAV XML value exceeds the size limit"
        );
    }
    ensure!(saw_root && stack.is_empty(), "incomplete WebDAV XML");
    Ok(rows)
}

fn active_text(stack: &[Tag]) -> bool {
    use Tag::*;
    matches!(
        stack,
        [Multi, Response, Href | Status] | [Multi, Response, PropStat, Status]
    )
}

fn status_code(value: &str) -> Result<StatusCode> {
    let mut words = value.split_whitespace();
    ensure!(
        words.next().is_some_and(|word| word.starts_with("HTTP/")),
        "invalid WebDAV status"
    );
    words
        .next()
        .and_then(|word| word.parse::<u16>().ok())
        .filter(|code| (100..=599).contains(code))
        .and_then(|code| StatusCode::from_u16(code).ok())
        .ok_or_else(|| anyhow!("invalid WebDAV status"))
}

fn path(url: &Url) -> Option<Vec<String>> {
    let mut segments = url.path_segments()?.collect::<Vec<_>>();
    if segments.last() == Some(&"") {
        segments.pop();
    }
    segments
        .into_iter()
        .map(|part| {
            let decoded = percent_decode_str(part).decode_utf8().ok()?;
            if decoded.contains(['/', '\\']) || decoded.chars().any(char::is_control) {
                return None;
            }
            Some(decoded.into_owned())
        })
        .collect()
}

fn checked_url(base: &Url, href: &str) -> Option<Url> {
    if href.contains('\\') || href.chars().any(char::is_control) {
        return None;
    }
    let url = base.join(href).ok()?;
    if url.origin() != base.origin()
        || crate::address::has_user_info(&url)
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return None;
    }
    Some(url)
}

pub(super) fn child_name(base: &Url, href: &str) -> Option<String> {
    let url = checked_url(base, href)?;
    if url.path().ends_with('/') {
        return None;
    }
    let child = path(&url)?;
    let parent = path(base)?;
    if child.len() != parent.len() + 1 || !child.starts_with(&parent) {
        return None;
    }
    child.into_iter().last()
}

pub(super) fn same_resource(base: &Url, href: &str) -> bool {
    checked_url(base, href)
        .and_then(|url| path(&url))
        .zip(path(base))
        .is_some_and(|(a, b)| a == b)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reject_external_entities_and_untrusted_hrefs() {
        assert!(parse(b"<!DOCTYPE foo [<!ENTITY sample SYSTEM 'file:///forbidden'>]><multistatus xmlns='DAV:'/>").is_err());
        let url = Url::parse("https://host.invalid/dav/root/records/").unwrap();
        assert_eq!(
            child_name(&url, "child.json").as_deref(),
            Some("child.json")
        );
        assert_eq!(
            child_name(&url, "https://other.invalid/dav/root/records/child.json"),
            None
        );
        assert_eq!(child_name(&url, "/elsewhere/records/child.json"), None);
        assert_eq!(child_name(&url, "/dav/root/records/sub/child.json"), None);
        assert_eq!(child_name(&url, "/dav/root/records/%2Fchild.json"), None);
    }
}
