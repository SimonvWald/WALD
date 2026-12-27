#!/usr/bin/env bash
# Arma WALD.exe y WALD-Instalar.exe para la página, sin rutas ni nombres de esta PC adentro.
# Uso: bash armar-publico.sh <carpeta de salida>.  Nunca publicar lo que sale de un «cargo build» común.
set -euo pipefail
OUT="$(mkdir -p "$1" && cd "$1" && pwd)"; cd "$(dirname "$0")"; U="$(cygpath -w "$HOME")"; UF="$(cygpath -m "$HOME")"; V="$(cygpath -w "$PWD")"
export PATH="$HOME/.cargo/bin:$PATH" CARGO_TARGET_DIR="$UF/.wald-pub-target"
export CARGO_ENCODED_RUSTFLAGS="$(printf '%s\x1f%s\x1f%s' "--remap-path-prefix=$U=C:\\u" "--remap-path-prefix=$UF=C:/u" "--remap-path-prefix=$V=wald")"
nice -n 19 cargo build --release 2>&1 | tail -1; cp "$CARGO_TARGET_DIR/release/vivo.exe" "$OUT/WALD.exe"
VER="$(grep -m1 '^version' Cargo.toml | cut -d'"' -f2)"; O="$(cygpath -w "$OUT")"
python scripts/recursos.py "$O\\WALD.exe" "$VER" "WALD, estudio para transmitir en vivo"
(cd instalador; nice -n 19 cargo build --release 2>&1 | tail -1); cp "$CARGO_TARGET_DIR/release/wald-instalar.exe" "$OUT/WALD-Instalar.exe"
python scripts/recursos.py "$O\\WALD-Instalar.exe" "$VER" "Instalador de WALD" "$O\\WALD.exe"
python - "$(basename "$HOME")" "$(cygpath -m "$OUT")" <<'P'
import sys,os
u,d=sys.argv[1].lower(),sys.argv[2]; mal=0
# privado.txt (no se publica): una palabra tuya por línea que nunca tiene que salir en el programa
privado=[x.strip().lower() for x in open('privado.txt',encoding='utf-8') if x.strip()] if os.path.exists('privado.txt') else []
for f in ('WALD.exe','WALD-Instalar.exe'):
    b=open(d+'/'+f,'rb').read()
    for x in (b'https://simonvwald.github.io/WALD/',b'/repos/SimonvWald/WALD/',b'https://github.com/SimonvWald/WALD/releases/download/'): b=b.replace(x,b'')  # direcciones públicas del proyecto
    b=b.lower()
    for k in (u,*privado,'@gmail','users\\','users/'):
        n=b.count(k.encode())+b.count(k.encode('utf-16le'))
        if n: mal+=1; print(f,'LLEVA DATOS PERSONALES:',n)
sys.exit('NO PUBLICAR' if mal else print('limpio'))
P
