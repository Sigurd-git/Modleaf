# Modleaf macOS package tool

Run from the project root on macOS with Rust 1.95 or later.

```sh
cargo run --offline --release --manifest-path crates/package/Cargo.toml -- \
  target/release/modleaf dist/Modleaf.app
```

Both paths may contain spaces. The input must be a thin macOS arm64 Mach-O
executable with a deployment target of macOS 14.0 or earlier. The resulting
bundle declares macOS 14.0 as its minimum, runs as a regular Dock app, and
carries its independent window and bundle icon. `icon_rgba(edge)` exposes the
same vector drawing as straight-alpha RGBA8.

The output must be a new `.app` directory under the current user's home or
`/private/tmp`. The tool creates missing parents within those locations,
refuses to replace an existing bundle, and leaves any partially built bundle
in place if an error occurs. It generates the Info.plist, a multi-size ICNS
and a PNG using Rust, then uses the macOS system `codesign` command to sign
ad hoc without a timestamp and verify the complete bundle. It does not open
the resulting application, write to a system installation directory, or
notarize, install, or distribute the bundle.
