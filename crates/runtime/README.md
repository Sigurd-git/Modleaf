# Local plug-in runtime

Modleaf can install a user-selected SDK manifest and a standalone native
program. Installation makes the actions available for explicit invocation.
Discovery, installation, enabling, disabling, and listing never launch a
program. Install and run local code only when you trust its author and contents.

## Development and use

1. Call `scaffold(new_directory, plugin_id, target_id)` to create a fresh
   project. Run `cargo build --offline` from that project once Rust and the
   SDK's serde dependencies are cached. The SDK is included as local source,
   so the generated project does not need the Modleaf source tree or a Git URL.
2. Select the generated `modleaf.json` and
   `target/debug/modleaf-local-plugin` when explicitly installing. A release
   binary can be installed the same way. The selected executable must be
   native for the local platform and must run without adjacent assets.
3. Call `run(id, action, input)` after the user requests that action. The
   request includes the manifest protocol identifiers and the supplied text.
   The host verifies the complete response, including exact protocol, plug-in
   and action identifiers, and rejects extra fields or stdout text. Stderr
   is discarded. The runner invokes the executable directly with no shell.

Installations live under a private `plugins` subdirectory of the existing
application data root. Installation rejects identifier conflicts and the
reserved `org.modleaf.*` namespace. The recorded SHA-256 digests bind the
installed manifest and executable bytes to the local installation. The host
checks both before launching a copied executable in a fresh private directory.
Installed files must be regular, private files owned by the current user,
and symbolic links are refused along the opened paths. An explicitly selected
source executable can be an ordinary Cargo hard link since only its bytes
are copied into the installation. Digest metadata kept under the same account
cannot attest to an author's identity or protect against an account compromise.

A launched process has an empty environment and a five-second deadline. The
runner caps serialized input and stdout at the SDK protocol limit. On errors
or completion it stops the job's process group and reaps its leader. Deliberate
detachment can escape process-group cleanup. Disabling a plug-in blocks later
invocations. Uninstalling removes only the known installation files, and an
unexpected entry blocks it. The private per-invocation directory is temporary.

**This is not an OS sandbox.** A running plug-in has the privileges of the
Modleaf user and can access resources that user can access, including files
outside its working directory and network services. The local digest, empty
environment, and process deadline do not restrict those privileges.

The macOS runtime and scaffold have integration tests. A Linux implementation
uses the same protocol and filesystem rules. Linux behavior has not been
validated on a Linux host.
