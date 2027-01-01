#!/usr/bin/env bash
# Cross-build from WSL. Requires Rust's Windows GNU target and MinGW-w64 POSIX.
set -euo pipefail
cd "$(dirname "$0")/.."
target=x86_64-pc-windows-gnu
export CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER=x86_64-w64-mingw32-gcc
cargo build --target "$target" --release --locked -p gp-studio -p gp-plugin-note-counter -p gp-plugin-practice-plan
build="${CARGO_TARGET_DIR:-target}/$target/release"
out=dist/GPStudio-WSL-win64
mkdir -p "$out/assets"
cp "$build/gp-studio.exe" "$out/GPStudio.exe"
cp "$build/gp-studio-mcp.exe" "$out/"
mkdir -p "$out/docs"
cp docs/mcp.md "$out/docs/"
for dll in libwinpthread-1.dll libstdc++-6.dll libgcc_s_seh-1.dll; do
    cp "$(x86_64-w64-mingw32-g++ -print-file-name="$dll")" "$out/"
done
cp README.md LICENSE NOTICE docs/{plugins,sound-source-interface}.md "$out/"
cp assets/{Bravura-OFL,GeneralUser-GS-LICENSE}.txt "$out/assets/"
for plugin in note-counter practice-plan; do
    manifest="plugins/$plugin/plugin.json"
    if [[ -f "$manifest" ]]; then
        mkdir -p "$out/plugins/$plugin"
        cp "$manifest" "$build/gp_${plugin//-/_}.dll" "$out/plugins/$plugin/"
    fi
done
python3 - "$out" <<'PY'
from pathlib import Path
from zipfile import ZipFile, ZIP_DEFLATED
import sys
folder = Path(sys.argv[1])
with ZipFile(folder.with_suffix('.zip'), 'w', ZIP_DEFLATED, compresslevel=5) as archive:
    for path in sorted(folder.rglob('*')):
        if path.is_file():
            archive.write(path, path.relative_to(folder.parent))
PY
echo "$out.zip"
