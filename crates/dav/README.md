# Harborleaf v1 WebDAV transport

`Dav::connect` validates the endpoint and builds the client without sending network requests. The connection uses the operating system's trusted roots for HTTPS. Plain HTTP is limited to localhost and the private literal addresses accepted by Harborleaf v1. GET redirects must use HTTPS and omit the account credentials and cookies. PROPFIND may follow one same-origin redirect that only changes the trailing slash. Write operations never follow redirects.

The archive uses the configured endpoint, remote path and folder, followed by `harborleaf-v1/`. Keep the same endpoint spelling and username to recover the old target identity. Ambiguous traversal paths are rejected. Supported keys are `records/<UUID>.json`, `records/<UUID>.codex-zstd` and `objects/<sha256>.bin`.

`probe` uses Depth 0 to verify the endpoint and records collections, with an eight-second budget across both checks. It returns false when the endpoint is valid and the records collection is missing. It reads collection metadata without listing files or creating directories.

`prepare` creates the archive collections as needed and probes MOVE behavior with temporary files. `put` also prepares the connection before its first write if needed. It compares an existing destination, writes new bytes to a randomly named staging file, verifies the staging file, and publishes with `Overwrite: F`. A final download verifies the SHA-256 and length. The only files deleted by the transport are temporary objects it has created. An interrupted upload may leave a pending file if the server's response does not establish ownership.

`contains` checks availability and size. To verify bytes when exporting or restoring an object, compare the output from `get` with the expected hash before committing it. Use a temporary output for `get` since a failed download can leave partial bytes in its writer.

Run the isolated tests with `cargo test --locked --offline`. The network fixtures bind only to loopback.
