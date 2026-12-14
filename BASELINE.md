# KOUHAI Runtime · v0.1.0-mvp

Source snapshot for MVP-002-B and MVP-003-A. The Rust runtime and Swift desktop
use a local test provider. Run logs, private material, local audit tools and
historical acceptance reports are outside this snapshot.

Build the Rust binaries with `cargo build --locked --workspace`. On macOS,
`desktop/build.sh test`, `desktop/build.sh client-test` and `desktop/build.sh build`
exercise the desktop and build the app. The Minecraft adapter is separate.
The LAN verifier is local only.

The runtime context tests require the approved local PDF outside the checkout
and its verified extraction under `target/mvp-002-b/`. The archive version of
`desktop/Tests/canon.py` uses byte ranges and verifies the full output digest.
Its stdout is private. Use the local wrapper `desktop/runtime.sh test` only on
a provisioned machine with the pinned PDF, Python environment and Cargo cache.
The Rust context test checks the digest of all ordered excerpts. These two
files differ from the original local test helpers. Keep their local originals
out of future commits.

For a provisioned checkout, run `cargo test --locked --workspace --all-features`
after extraction. The optional history scenarios also require a separate local
read-only restore. No credentials, history or model weights are distributed.
