#![forbid(unsafe_code)]

use anyhow::{Context, Result, anyhow, bail, ensure};
use modleaf_package::icon_rgba;
use std::ffi::OsStr;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::process::Command;

const INFO_PLIST: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleDevelopmentRegion</key><string>en</string>
  <key>CFBundleDisplayName</key><string>Modleaf</string>
  <key>CFBundleExecutable</key><string>Modleaf</string>
  <key>CFBundleIconFile</key><string>AppIcon.icns</string>
  <key>CFBundleIdentifier</key><string>com.sigurdgit.Modleaf</string>
  <key>CFBundleInfoDictionaryVersion</key><string>6.0</string>
  <key>CFBundleName</key><string>Modleaf</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>__VERSION__</string>
  <key>CFBundleVersion</key><string>2</string>
  <key>LSMinimumSystemVersion</key><string>14.0</string>
  <key>NSLocalNetworkUsageDescription</key><string>用来连接你指定的局域网存储，测试连接、备份和取回文件。Modleaf 不会扫描其他设备。</string>
  <key>NSAccessibilityUsageDescription</key><string>如果您启用了需要辅助功能权限的插件，Modleaf 会使用此权限访问所选应用的界面，以执行您请求的操作。</string>
  <key>NSHighResolutionCapable</key><true/>
</dict>
</plist>
"#;

fn main() {
    if let Err(error) = run() {
        eprintln!("Modleaf package failed: {error:#}");
        std::process::exit(1);
    }
}

fn run() -> Result<()> {
    ensure!(
        cfg!(target_os = "macos"),
        "packaging requires macOS and /usr/bin/codesign"
    );
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    ensure!(
        matches!(args.len(), 2 | 3),
        "usage: modleaf-package <arm64-executable> <output.app> [text-utils]"
    );
    let input = Path::new(&args[0]);
    let output = Path::new(&args[1]);
    ensure!(
        input.metadata()?.is_file(),
        "input must be a Mach-O executable file"
    );
    let mut binary = File::open(input).with_context(|| format!("open {}", input.display()))?;
    validate_macho(&mut binary).context("validate input Mach-O")?;
    let output = output_path(output)?;
    fs::create_dir(&output).with_context(|| {
        format!(
            "create {} (the bundle must not already exist)",
            output.display()
        )
    })?;
    if let Err(error) = assemble(&output, input, args.get(2).map(Path::new)) {
        return Err(error.context(format!(
            "an incomplete bundle may remain at {}",
            output.display()
        )));
    }
    println!("Signed and verified {}", output.display());
    Ok(())
}

fn output_path(requested: &Path) -> Result<PathBuf> {
    ensure!(
        requested.extension() == Some(OsStr::new("app")),
        "the output must end in .app"
    );
    ensure!(
        !requested
            .components()
            .any(|part| part == Component::ParentDir),
        "the output path cannot contain '..' components"
    );
    let requested = if requested.is_absolute() {
        requested.to_owned()
    } else {
        std::env::current_dir()?.join(requested)
    };
    let leaf = requested.file_name().context("missing .app bundle name")?;
    let mut existing = requested
        .parent()
        .context("missing output parent directory")?;
    let mut missing = Vec::new();
    loop {
        match existing.symlink_metadata() {
            Ok(_) => break,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                missing.push(
                    existing
                        .file_name()
                        .context("invalid output parent directory")?,
                );
                existing = existing.parent().context("no existing output ancestor")?;
            }
            Err(error) => return Err(error).context("inspect output parent directory"),
        }
    }
    let mut parent = existing
        .canonicalize()
        .context("resolve output parent directory")?;
    ensure!(parent.is_dir(), "the output parent must be a directory");
    ensure!(
        allowed_output_parent(&parent),
        "the output must be inside the user's home directory or /private/tmp"
    );
    for component in missing.into_iter().rev() {
        parent.push(component);
        match fs::create_dir(&parent) {
            Ok(()) => (),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => (),
            Err(error) => return Err(error).context("create output parent directory"),
        }
        ensure!(
            parent.symlink_metadata()?.file_type().is_dir(),
            "output parent is not an ordinary directory"
        );
    }
    Ok(parent.join(leaf))
}

fn allowed_output_parent(path: &Path) -> bool {
    if path.starts_with("/private/tmp") {
        return true;
    }
    dirs::home_dir()
        .and_then(|home| home.canonicalize().ok())
        .is_some_and(|home| {
            // Avoid a misconfigured HOME giving the packaging process permission
            // to operate under a system directory.
            home.starts_with("/Users") && home != Path::new("/Users") && path.starts_with(home)
        })
}

fn assemble(bundle: &Path, input: &Path, example: Option<&Path>) -> Result<()> {
    let contents = bundle.join("Contents");
    let executables = contents.join("MacOS");
    let resources = contents.join("Resources");
    fs::create_dir(&contents)?;
    fs::create_dir(&executables)?;
    fs::create_dir(&resources)?;
    let program = executables.join("Modleaf");
    let mut source = File::open(input).context("reopen input executable")?;
    let mut target = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&program)?;
    io::copy(&mut source, &mut target).context("copy executable")?;
    target.sync_all().context("flush bundled executable")?;
    drop(target);
    validate_macho(&mut File::open(&program)?).context("validate packaged executable")?;
    make_executable(&program)?;
    if let Some(example) = example {
        let mut file = File::open(example).context("open Text Tools executable")?;
        ensure!(
            file.metadata()?.len() <= 128 * 1024 * 1024,
            "oversized example executable"
        );
        validate_macho(&mut file)?;
        let example_program = executables.join("text-utils");
        fs::copy(example, &example_program)?;
        validate_macho(&mut File::open(&example_program)?)?;
        make_executable(&example_program)?;
        codesign(
            &["--force", "--sign", "-", "--timestamp=none"],
            &example_program,
        )?;
        write_new(
            &resources.join("modleaf.json"),
            include_bytes!("../../../examples/text-utils/modleaf.json"),
        )?;
    }
    let info = INFO_PLIST.replace("__VERSION__", env!("CARGO_PKG_VERSION"));
    write_new(&contents.join("Info.plist"), info.as_bytes())?;
    let (icns, png) = bundle_icons()?;
    write_new(&resources.join("AppIcon.icns"), &icns)?;
    write_new(&resources.join("AppIcon.png"), &png)?;
    codesign(&["--force", "--sign", "-", "--timestamp=none"], bundle)
        .context("sign bundle ad hoc")?;
    codesign(&["--verify", "--deep", "--strict", "--verbose=2"], bundle)
        .context("verify bundle signature")?;
    Ok(())
}

fn write_new(path: &Path, bytes: &[u8]) -> Result<()> {
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)?
        .write_all(bytes)
        .with_context(|| format!("write {}", path.display()))
}

#[cfg(unix)]
fn make_executable(path: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o755))?;
    Ok(())
}

#[cfg(not(unix))]
fn make_executable(_: &Path) -> Result<()> {
    bail!("packaging requires macOS");
}

fn codesign(options: &[&str], bundle: &Path) -> Result<()> {
    let output = Command::new("/usr/bin/codesign")
        .args(options)
        .arg(bundle)
        .output()?;
    if !output.status.success() {
        bail!(
            "codesign {}: {}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(())
}

const MH_MAGIC_64: u32 = 0xfeed_facf;
const CPU_TYPE_ARM64: u32 = 0x0100_000c;
const MH_EXECUTE: u32 = 2;
const LC_VERSION_MIN_MACOSX: u32 = 0x24;
const LC_BUILD_VERSION: u32 = 0x32;
const PLATFORM_MACOS: u32 = 1;
const MACOS_14_0: u32 = 14 << 16;
const MAX_LOAD_COMMANDS_BYTES: usize = 32 * 1024 * 1024;

fn u32le(bytes: &[u8]) -> u32 {
    u32::from_le_bytes(bytes[..4].try_into().expect("4-byte load command field"))
}

fn validate_macho(reader: &mut impl Read) -> Result<()> {
    let mut header = [0u8; 32];
    reader
        .read_exact(&mut header)
        .context("read Mach-O header")?;
    ensure!(
        u32le(&header) == MH_MAGIC_64,
        "the input must be a thin, little-endian 64-bit Mach-O"
    );
    ensure!(
        u32le(&header[4..]) == CPU_TYPE_ARM64,
        "the input must target Apple Silicon (arm64)"
    );
    ensure!(
        u32le(&header[8..]) & 0x00ff_ffff <= 1,
        "the input requires an unsupported arm64 subtype"
    );
    ensure!(
        u32le(&header[12..]) == MH_EXECUTE,
        "the Mach-O must be an executable"
    );
    let commands = u32le(&header[16..]) as usize;
    let command_bytes = u32le(&header[20..]) as usize;
    ensure!(
        command_bytes <= MAX_LOAD_COMMANDS_BYTES && commands <= command_bytes / 8,
        "invalid Mach-O load command table"
    );
    let mut table = vec![0u8; command_bytes];
    reader
        .read_exact(&mut table)
        .context("read Mach-O load commands")?;

    let mut remaining = table.as_slice();
    let mut min_version = None;
    for _ in 0..commands {
        ensure!(remaining.len() >= 8, "truncated Mach-O load command");
        let kind = u32le(remaining);
        let size = u32le(&remaining[4..]) as usize;
        ensure!(
            (8..=remaining.len()).contains(&size) && size.is_multiple_of(8),
            "invalid Mach-O load command length"
        );
        let record = &remaining[..size];
        let declared = match kind {
            LC_BUILD_VERSION => {
                ensure!(
                    size >= 24 && u32le(&record[8..]) == PLATFORM_MACOS,
                    "the input executable must target macOS"
                );
                Some(u32le(&record[12..]))
            }
            LC_VERSION_MIN_MACOSX => {
                ensure!(size >= 16, "invalid macOS version command");
                Some(u32le(&record[8..]))
            }
            _ => None,
        };
        if let Some(declared) = declared {
            ensure!(
                min_version.replace(declared).is_none(),
                "ambiguous Mach-O target version"
            );
        }
        remaining = &remaining[size..];
    }
    ensure!(
        remaining.is_empty(),
        "unused bytes in Mach-O load command table"
    );
    let min_version =
        min_version.context("the Mach-O does not declare a macOS deployment target")?;
    ensure!(
        min_version <= MACOS_14_0,
        "the input requires a version newer than macOS 14.0"
    );
    Ok(())
}

fn encode_png(edge: u32) -> Result<Vec<u8>> {
    let pixels = icon_rgba(edge);
    ensure!(
        pixels.len() == (edge * edge * 4) as usize,
        "failed to render the icon at {edge}px"
    );
    let mut bytes = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut bytes, edge, edge);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_source_srgb(png::SrgbRenderingIntent::Perceptual);
        let mut writer = encoder.write_header()?;
        writer.write_image_data(&pixels)?;
        writer.finish()?;
    }
    Ok(bytes)
}

fn bundle_icons() -> Result<(Vec<u8>, Vec<u8>)> {
    let variants: &[(u32, &[&[u8; 4]])] = &[
        (16, &[b"icp4"]),
        (32, &[b"icp5", b"ic11"]),
        (64, &[b"icp6", b"ic12"]),
        (128, &[b"ic07"]),
        (256, &[b"ic08", b"ic13"]),
        (512, &[b"ic09", b"ic14"]),
        (1024, &[b"ic10"]),
    ];
    let mut container = b"icns\0\0\0\0".to_vec();
    let mut largest = None;
    for &(edge, types) in variants {
        let png = encode_png(edge)?;
        let length = u32::try_from(png.len() + 8)
            .context("icon element is too large")?
            .to_be_bytes();
        for kind in types {
            container.extend_from_slice(*kind);
            container.extend_from_slice(&length);
            container.extend_from_slice(&png);
        }
        largest = Some(png);
    }
    let length = u32::try_from(container.len())
        .context("ICNS container is too large")?
        .to_be_bytes();
    container[4..8].copy_from_slice(&length);
    let png = largest.ok_or_else(|| anyhow!("no icon images were rendered"))?;
    Ok((container, png))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn arm(input: u32, platform: u32, version: u32) -> Vec<u8> {
        let words = [
            MH_MAGIC_64,
            input,
            0,
            MH_EXECUTE,
            1,
            24,
            0,
            0,
            LC_BUILD_VERSION,
            24,
            platform,
            version,
            version,
            0,
        ];
        words.into_iter().flat_map(u32::to_le_bytes).collect()
    }

    #[test]
    fn macho_checks_architecture_and_deployment_target() {
        let input = arm(CPU_TYPE_ARM64, PLATFORM_MACOS, MACOS_14_0);
        validate_macho(&mut Cursor::new(&input)).unwrap();
        assert!(validate_macho(&mut Cursor::new(&input[..input.len() - 1])).is_err());
        assert!(
            validate_macho(&mut Cursor::new(arm(
                0x0100_0007,
                PLATFORM_MACOS,
                MACOS_14_0
            )))
            .is_err()
        );
        assert!(validate_macho(&mut Cursor::new(arm(CPU_TYPE_ARM64, 2, MACOS_14_0))).is_err());
        assert!(
            validate_macho(&mut Cursor::new(arm(
                CPU_TYPE_ARM64,
                PLATFORM_MACOS,
                15 << 16
            )))
            .is_err()
        );
    }

    #[test]
    fn icns_chunks_contain_the_expected_png_sizes() {
        let (container, largest) = bundle_icons().unwrap();
        assert_eq!(&container[..4], b"icns");
        assert_eq!(
            u32::from_be_bytes(container[4..8].try_into().unwrap()) as usize,
            container.len()
        );
        let mut contents = &container[8..];
        let expected = [
            (b"icp4", 16),
            (b"icp5", 32),
            (b"ic11", 32),
            (b"icp6", 64),
            (b"ic12", 64),
            (b"ic07", 128),
            (b"ic08", 256),
            (b"ic13", 256),
            (b"ic09", 512),
            (b"ic14", 512),
            (b"ic10", 1024),
        ];
        for (kind, edge) in expected {
            assert_eq!(&contents[..4], kind);
            let length = u32::from_be_bytes(contents[4..8].try_into().unwrap()) as usize;
            let payload = &contents[8..length];
            let png = png::Decoder::new(Cursor::new(payload)).read_info().unwrap();
            assert_eq!(png.info().width, edge);
            assert_eq!(png.info().height, edge);
            if edge == 1024 {
                assert_eq!(payload, &largest);
            }
            contents = &contents[length..];
        }
        assert!(contents.is_empty());
    }

    #[test]
    fn system_output_targets_are_rejected() {
        for path in [
            "/Applications",
            "/Library",
            "/usr/local",
            "/System",
            "/private/etc",
        ] {
            assert!(!allowed_output_parent(Path::new(path)));
        }
        assert!(allowed_output_parent(Path::new(
            "/private/tmp/bundle fixture"
        )));
        assert!(!allowed_output_parent(Path::new("/private/tmpish")));
    }
}
