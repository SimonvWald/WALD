#!/usr/bin/env bash
# Arma la cámara virtual (camara/) y la deja en assets/WALD-camara.dll, que va adentro de WALD.exe.
# Hace falta solo si cambia el código de camara/.
set -euo pipefail
cd "$(dirname "$0")/.."; A="$PWD/assets/WALD-camara.dll"; U="$(cygpath -w "$HOME")"; UF="$(cygpath -m "$HOME")"; V="$(cygpath -w "$PWD")"
export PATH="$HOME/.cargo/bin:$PATH" CARGO_TARGET_DIR="$UF/.wald-pub-target"
export CARGO_ENCODED_RUSTFLAGS="$(printf '%s\x1f%s\x1f%s' "--remap-path-prefix=$U=C:\\u" "--remap-path-prefix=$UF=C:/u" "--remap-path-prefix=$V=wald")"
(cd camara; nice -n 5 cargo build --release 2>&1 | grep -E "^(warning|error)|Finished" -A8)
cp "$CARGO_TARGET_DIR/release/wald_camara.dll" "$A"
python scripts/recursos.py "$(cygpath -w "$A")" "$(grep -m1 '^version' camara/Cargo.toml | cut -d'"' -f2)" "Cámara virtual de WALD"
ls -la assets/WALD-camara.dll
