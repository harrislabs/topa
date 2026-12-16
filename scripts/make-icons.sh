#!/bin/bash
# assets/icon/topa.svg 에서 앱 아이콘(PNG·ICO·ICNS)을 만든다. macOS 에서 실행한다.
set -euo pipefail
cd "$(dirname "$0")/.."
OUT=assets/icon
TMP=$(mktemp -d)
trap 'rm -rf "$TMP"' EXIT

qlmanage -t -s 1024 -o "$TMP" "$OUT/topa.svg" >/dev/null 2>&1
mv "$TMP/topa.svg.png" "$OUT/topa-1024.png"

SET="$TMP/topa.iconset"
mkdir "$SET"
for s in 16 32 128 256 512; do
  sips -z $s $s "$OUT/topa-1024.png" --out "$SET/icon_${s}x${s}.png" >/dev/null
  d=$((s * 2))
  sips -z $d $d "$OUT/topa-1024.png" --out "$SET/icon_${s}x${s}@2x.png" >/dev/null
done
iconutil -c icns "$SET" -o "$OUT/topa.icns"

# ICO: PNG 를 그대로 담는 항목들(Windows Vista 이후 지원)
for s in 16 24 32 48 64 128 256; do
  sips -z $s $s "$OUT/topa-1024.png" --out "$TMP/ico_$s.png" >/dev/null
done
python3 - "$TMP" "$OUT/topa.ico" <<'PY'
import struct, sys
tmp, out = sys.argv[1:3]
sizes = [16, 24, 32, 48, 64, 128, 256]
imgs = [open(f"{tmp}/ico_{s}.png", "rb").read() for s in sizes]
head = struct.pack("<HHH", 0, 1, len(sizes))
offset = 6 + 16 * len(sizes)
entries = b""
for s, data in zip(sizes, imgs):
    entries += struct.pack("<BBBBHHII", s % 256, s % 256, 0, 0, 1, 32, len(data), offset)
    offset += len(data)
open(out, "wb").write(head + entries + b"".join(imgs))
PY
echo "만든 파일: $OUT/topa-1024.png topa.icns topa.ico"
