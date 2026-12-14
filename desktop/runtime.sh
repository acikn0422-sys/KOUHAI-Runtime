#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/.."
umask 077
export PYTHONDONTWRITEBYTECODE=1
out="$PWD/target/mvp-002-b"
export CARGO_TARGET_DIR="$out/rust"
bin="$CARGO_TARGET_DIR/debug/kouhai-runtime"
action=${1:-status}
if [[ $# -gt 0 ]]; then shift; fi
case "$action" in
 build|test)
    pdf="$HOME/.cache/codex-runtimes/codex-primary-runtime/dependencies/python/bin/python3.12"
    mkdir -p "$out"
    "$pdf" -IB desktop/Tests/canon.py > "$out/canon.$$.json"
    mv "$out/canon.$$.json" "$out/canon.json"
    if ! command -v cargo >/dev/null; then
        export PATH="$HOME/Quiet Core/.toolchain.local/rustup/toolchains/stable-aarch64-apple-darwin/bin:$PATH"
    fi
    # Never give Cargo write access to a historical experiment cache.
    cache=target/bridge001c2r1-p1awxozd/cargo-home/registry
    if [[ -d "$cache" ]]; then
        export CARGO_HOME="$out/cargo-home"
        if [[ ! -d "$CARGO_HOME/registry/cache" ]]; then
            mkdir -p "$CARGO_HOME/registry"
            cp -R "$cache/index" "$cache/cache" "$CARGO_HOME/registry/"
        fi
    fi
    exec cargo "$action" --locked --offline -p kouhai-bridge --bin kouhai-runtime "$@" ;;
 start|serve|stop|status|inject)
    exec "$bin" "$action" --data-dir "$HOME/Library/Application Support/KOUHAI Runtime Dev-B" "$@" ;;
 pipeline) exec python3 desktop/Tests/pipeline.py "$bin" "$@" ;;
 ipc) exec python3 desktop/Tests/ipc.py "$bin" "$@" ;;
 native) exec python3 desktop/Tests/native.py "$bin" "$@" ;;
 local|mock) exec open "$out/KOUHAI Desktop.app" --args "--$action" ;;
 *) echo 'runtime.sh build|test|start|serve|stop|status|inject|local|mock|ipc|native|pipeline' >&2; exit 2 ;;
esac
