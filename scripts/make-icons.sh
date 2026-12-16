#!/bin/bash
# assets/icon/topa.svg(48px 이상)와 topa-small.svg(16~32px)에서 앱 아이콘(PNG·ICO·ICNS)을 만든다.
# macOS 에서 실행한다. SVG 는 투명 배경을 지키려고 headless 브라우저로 그린다
# (BROWSER 로 Chromium 계열 실행 파일을 지정할 수 있다).
set -euo pipefail
cd "$(dirname "$0")/.."
OUT=assets/icon
TMP=$(mktemp -d)
trap 'rm -rf "$TMP"' EXIT
BROWSER=${BROWSER:-"/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"}

# render <svg> <png>: 1024x1024, 모서리는 투명.
render() {
  local src
  src=$(cd "$(dirname "$1")" && pwd)/$(basename "$1")
  printf '<html><body style="margin:0;background:transparent"><img src="file://%s" width="1024" height="1024" style="display:block"></body></html>' "$src" > "$TMP/page.html"
  "$BROWSER" --headless=new --disable-gpu --hide-scrollbars --default-background-color=00000000 \
    --window-size=1024,1024 --screenshot="$2" "file://$TMP/page.html" >/dev/null 2>&1
}
render "$OUT/topa.svg" "$OUT/topa-1024.png"
render "$OUT/topa-small.svg" "$TMP/small-1024.png"

# pick <크기>: 32px 이하는 단순화한 그림을 쓴다.
pick() { if [ "$1" -le 32 ]; then echo "$TMP/small-1024.png"; else echo "$OUT/topa-1024.png"; fi; }

SET="$TMP/topa.iconset"
mkdir "$SET"
for s in 16 32 128 256 512; do
  sips -z $s $s "$(pick $s)" --out "$SET/icon_${s}x${s}.png" >/dev/null
  d=$((s * 2))
  sips -z $d $d "$(pick $d)" --out "$SET/icon_${s}x${s}@2x.png" >/dev/null
done
iconutil -c icns "$SET" -o "$OUT/topa.icns"

# ICO: PNG 를 그대로 담는 항목들(Windows Vista 이후 지원)
for s in 16 24 32 48 64 128 256; do
  sips -z $s $s "$(pick $s)" --out "$TMP/ico_$s.png" >/dev/null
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
