#!/usr/bin/env bash
# Cross-compile for the Raspberry Pi (aarch64).
#
# We link against an aarch64 libasound vendored under ./sysroot (pulled from the
# Pi). alsa-sys finds it via the pkg-config shim in sysroot/lib/pkgconfig. The
# default build target (aarch64-unknown-linux-gnu) and cross linker are set in
# .cargo/config.toml.
set -euo pipefail
HERE="$(cd "$(dirname "$0")" && pwd)"

export PKG_CONFIG_ALLOW_CROSS=1
export PKG_CONFIG_PATH="$HERE/sysroot/lib/pkgconfig"
# Deliberately leave PKG_CONFIG_SYSROOT_DIR unset: our alsa.pc uses absolute paths.

cd "$HERE"
if (($#)); then
    exec cargo build --locked --release "$@"
fi

cargo build --locked --release -p pianissimo -p pianissimo-web
(
    cd crates/frontend
    # Trunk 0.21 expects a boolean for NO_COLOR. Let it auto-detect the terminal.
    env -u NO_COLOR trunk build --release --locked
)
