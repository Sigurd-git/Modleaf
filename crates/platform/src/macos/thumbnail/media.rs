use anyhow::{Context, Result, bail, ensure};
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::time::Instant;

const MAX_BOXES: usize = 8192;
const MAX_NESTING: usize = 12;
const MAX_DATA_REFERENCES: u32 = 128;

pub(super) fn verify_supported(
    file: &mut (impl Read + Seek),
    path: &Path,
    size: u64,
    deadline: Instant,
) -> Result<()> {
    let suffix = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let mut head = [0; 64];
    let length = size.min(head.len() as u64) as usize;
    file.read_exact(&mut head[..length])
        .context("read thumbnail format header")?;
    let head = &head[..length];
    let matched = match suffix.as_str() {
        "pdf" => head.starts_with(b"%PDF-"),
        "png" => head.starts_with(b"\x89PNG\r\n\x1a\n"),
        "jpg" | "jpeg" => head.starts_with(b"\xff\xd8\xff"),
        "gif" => head.starts_with(b"GIF87a") || head.starts_with(b"GIF89a"),
        "tiff" | "tif" => head.starts_with(b"II*\0") || head.starts_with(b"MM\0*"),
        "bmp" => head.starts_with(b"BM"),
        "webp" => head.starts_with(b"RIFF") && head.get(8..12) == Some(b"WEBP"),
        "heic" | "heif" | "avif" => {
            let brand = head.get(8..12);
            let has_image_brands = [
                b"heic", b"heix", b"hevc", b"hevx", b"mif1", b"msf1", b"avif", b"avis",
            ]
            .into_iter()
            .any(|b| brand == Some(b));
            if head.get(4..8) != Some(b"ftyp") || !has_image_brands {
                return Err(anyhow::anyhow!(
                    "thumbnail media type does not match the cached file"
                ));
            }
            let boxes = inspect_isobmff(file, size, deadline)?;
            ensure!(boxes.image, "HEIF or AVIF file is missing image properties");
            true
        }
        "mov" | "mp4" | "m4v" => {
            let boxes = inspect_isobmff(file, size, deadline)?;
            ensure!(
                boxes.media && boxes.movie && boxes.self_contained,
                "video thumbnail requires a self-contained QuickTime or MP4 file"
            );
            true
        }
        _ => bail!("thumbnail media type is unsupported"),
    };
    ensure!(
        matched,
        "thumbnail media type does not match the cached file"
    );
    Ok(())
}

#[derive(Default)]
struct Boxes {
    count: usize,
    image: bool,
    movie: bool,
    media: bool,
    self_contained: bool,
}

fn inspect_isobmff(file: &mut (impl Read + Seek), size: u64, deadline: Instant) -> Result<Boxes> {
    let mut found = Boxes::default();
    scan_boxes(file, 0, size, 0, deadline, &mut found)?;
    Ok(found)
}

struct BoxHeader {
    kind: [u8; 4],
    body: u64,
    end: u64,
}

fn box_at(file: &mut (impl Read + Seek), start: u64, bound: u64) -> Result<BoxHeader> {
    ensure!(bound - start >= 8, "malformed thumbnail media box");
    file.seek(SeekFrom::Start(start))?;
    let mut head = [0; 8];
    file.read_exact(&mut head)?;
    let size = u32::from_be_bytes(head[..4].try_into()?);
    let kind = head[4..8].try_into()?;
    let (len, prefix) = match size {
        0 => (bound - start, 8),
        1 => {
            ensure!(
                bound - start >= 16,
                "malformed oversized thumbnail media box"
            );
            let mut extended = [0; 8];
            file.read_exact(&mut extended)?;
            (u64::from_be_bytes(extended), 16)
        }
        _ => (u64::from(size), 8),
    };
    ensure!(
        (prefix..=bound - start).contains(&len),
        "malformed thumbnail media box length"
    );
    Ok(BoxHeader {
        kind,
        body: start + prefix,
        end: start + len,
    })
}

fn scan_boxes(
    file: &mut (impl Read + Seek),
    start: u64,
    bound: u64,
    depth: usize,
    deadline: Instant,
    found: &mut Boxes,
) -> Result<()> {
    ensure!(
        depth <= MAX_NESTING,
        "thumbnail media structure is too deeply nested"
    );
    let mut pos = start;
    while pos < bound {
        found.count += 1;
        ensure!(
            found.count <= MAX_BOXES,
            "thumbnail media contains too many boxes"
        );
        ensure!(
            Instant::now() < deadline,
            "system thumbnail request timed out"
        );
        let b = box_at(file, pos, bound)?;
        match &b.kind {
            b"rmra" | b"rmda" => bail!("external QuickTime movie references are unsupported"),
            b"mdat" if depth == 0 && b.body < b.end => found.media = true,
            b"meta" => {
                // ISO HEIF and MP4 metadata boxes include a FullBox header.
                // QuickTime's optional non-FullBox metadata is not required
                // for the thumbnail and does not define media track sources.
                ensure!(b.end - b.body >= 4, "malformed thumbnail metadata box");
                if depth == 0 {
                    found.image = true;
                    scan_boxes(file, b.body + 4, b.end, depth + 1, deadline, found)?;
                }
            }
            b"moov" | b"trak" | b"mdia" | b"minf" | b"dinf" => {
                if depth == 0 && &b.kind == b"moov" {
                    found.movie = true;
                }
                scan_boxes(file, b.body, b.end, depth + 1, deadline, found)?;
            }
            b"dref" => {
                check_references(file, b.body, b.end)?;
                found.self_contained = true;
            }
            _ => (),
        }
        pos = b.end;
    }
    Ok(())
}

fn check_references(file: &mut (impl Read + Seek), start: u64, end: u64) -> Result<()> {
    ensure!(end - start >= 8, "malformed thumbnail data references");
    file.seek(SeekFrom::Start(start))?;
    let mut header = [0; 8];
    file.read_exact(&mut header)?;
    let count = u32::from_be_bytes(header[4..].try_into()?);
    ensure!(
        (1..=MAX_DATA_REFERENCES).contains(&count),
        "invalid thumbnail data reference count"
    );
    let mut pos = start + 8;
    for _ in 0..count {
        let entry = box_at(file, pos, end)?;
        ensure!(
            matches!(&entry.kind, b"url " | b"alis") && entry.end - entry.body == 4,
            "external thumbnail data references are unsupported"
        );
        file.seek(SeekFrom::Start(entry.body))?;
        let mut flag = [0; 4];
        file.read_exact(&mut flag)?;
        ensure!(
            flag == [0, 0, 0, 1],
            "external thumbnail data references are unsupported"
        );
        pos = entry.end;
    }
    ensure!(pos == end, "malformed thumbnail data references");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;
    use std::time::Duration;

    fn atom(kind: &[u8; 4], payload: &[u8]) -> Vec<u8> {
        let mut boxed = ((payload.len() + 8) as u32).to_be_bytes().to_vec();
        boxed.extend(kind);
        boxed.extend(payload);
        boxed
    }

    fn quicktime(reference: &[u8]) -> Vec<u8> {
        let mut props = vec![0, 0, 0, 0, 0, 0, 0, 1];
        props.extend(reference);
        let meta = [b"dref", b"dinf", b"minf", b"mdia", b"trak", b"moov"]
            .into_iter()
            .fold(props, |p, kind| atom(kind, &p));
        [meta, atom(b"mdat", b"synthetic bytes")].concat()
    }

    #[test]
    fn accepts_only_self_contained_media_references() {
        let deadline = Instant::now() + Duration::from_secs(1);
        let local = quicktime(&atom(b"url ", &[0, 0, 0, 1]));
        let external = quicktime(&atom(b"url ", &[0, 0, 0, 0]));
        let locator = quicktime(&atom(b"url ", b"\0\0\0\0https://fixture.invalid/data\0"));
        let reference_movie = atom(b"moov", &atom(b"rmra", b"synthetic"));
        let name = Path::new("synthetic.mov");
        assert!(
            verify_supported(&mut Cursor::new(&local), name, local.len() as u64, deadline).is_ok()
        );
        for data in [external, locator, reference_movie] {
            assert!(
                verify_supported(&mut Cursor::new(&data), name, data.len() as u64, deadline)
                    .is_err()
            );
        }
    }
}
