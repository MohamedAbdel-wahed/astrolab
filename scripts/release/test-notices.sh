#!/usr/bin/env bash
# notices.py must fail when a linked crate has no licence text, a licence deny.toml does not allow,
# or native code nobody has looked at. Run against made-up crates; no cargo needed.
set -uo pipefail
HERE=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
TMP=$(mktemp -d) || exit 2
trap 'rm -rf "$TMP"' EXIT
FAILS=0

# crate <name> <licence expression> [build dependency] [links]
crate() {
  mkdir -p "$TMP/reg/$1"
  local deps='[]' links=null
  [ -n "${3-}" ] && deps="[{\"name\":\"$3\",\"kind\":\"build\"}]"
  [ -n "${4-}" ] && links="\"$4\""
  printf '{"name":"%s","version":"1.0.0","id":"%s","license":"%s","authors":[],"repository":null,"manifest_path":"%s","dependencies":%s,"links":%s}\n' \
    "$1" "$1" "$2" "$TMP/reg/$1/Cargo.toml" "$deps" "$links" >>"$TMP/packages"
}
reset() {
  rm -rf "$TMP/reg" "$TMP/extra" "$TMP/packages" "$TMP/out"
  mkdir -p "$TMP/reg" "$TMP/extra" "$TMP/zig/lib/libc/musl" "$TMP/zig/lib/libunwind" "$TMP/doc/licenses"
  echo 'musl-notice' >"$TMP/zig/lib/libc/musl/COPYRIGHT"
  echo 'unwind-notice' >"$TMP/zig/lib/libunwind/LICENSE.TXT"
  echo 'zig-notice' >"$TMP/zig/LICENSE"
  echo '<html><body><h3>std-dependency</h3><pre>std-notice &amp; more</pre></body></html>' >"$TMP/doc/COPYRIGHT-library.html"
  for id in Apache-2.0 LLVM-exception MIT; do echo "text of $id" >"$TMP/doc/licenses/$id.txt"; done
  printf '[licenses]\nallow = ["MIT", "Apache-2.0"]\n' >"$TMP/deny.toml"
  : >"$TMP/packages"
  crate good 'MIT OR GPL-3.0-only'
  echo 'good-notice' >"$TMP/reg/good/LICENSE-MIT"
  crate chrono-tz MIT
  mkdir "$TMP/reg/chrono-tz/tz"
  printf 'News\n\nRelease 2031c - later\n\nRelease 2031b - earlier\n' >"$TMP/reg/chrono-tz/tz/NEWS"
  echo 'tz-public-domain' >"$TMP/reg/chrono-tz/tz/LICENSE"
}
generate() {
  local members='["own"]' file
  { printf '{"workspace_members":%s,"packages":[' "$members"; paste -sd, "$TMP/packages"; printf ']}'; } >"$TMP/meta.json"
  sed -E 's/^\{"name":"([^"]*)".*/\1 v1.0.0/' "$TMP/packages" >"$TMP/tree"
  file=$TMP/out
  python3 -I "$HERE/notices.py" --metadata "$TMP/meta.json" --tree "$TMP/tree" --deny "$TMP/deny.toml" \
    --extra "$TMP/extra" --zig "$TMP/zig" --rust-doc "$TMP/doc" --out "$file" >"$TMP/log" 2>&1
}
# run <description> <want status> <text expected in the log>
run() {
  local rc
  generate
  rc=$?
  if [ "$rc" -eq "$2" ] && grep -q -- "${3:-.*}" "$TMP/log"; then echo "ok   $1"; else
    echo "FAIL $1: status $rc: $(cat "$TMP/log")"
    FAILS=$((FAILS + 1))
  fi
}
has() { if grep -qF -- "$2" "$TMP/out" 2>/dev/null; then echo "ok   $1"; else echo "FAIL $1"; FAILS=$((FAILS + 1)); fi; }
lacks() { if grep -qF -- "$2" "$TMP/out" 2>/dev/null; then echo "FAIL $1"; FAILS=$((FAILS + 1)); else echo "ok   $1"; fi; }

reset
run "complete inputs" 0 ""
has "the crate's text" good-notice
has "musl" musl-notice
has "libunwind" unwind-notice
has "zig runtime" zig-notice
has "standard library, as text" "std-notice & more"
has "the standard library's licence texts" "text of Apache-2.0"
has "tz data" "IANA Time Zone Database 2031c"
reset
rm "$TMP/reg/chrono-tz/tz/NEWS"
run "tz data of unknown release" 1 "cannot tell the time zone database release"

reset
crate bare MIT
run "a crate without a licence text" 1 "bare 1.0.0: no licence text"
if [ -e "$TMP/out" ]; then echo "FAIL a failed run left a file"; FAILS=$((FAILS + 1)); fi
echo 'reviewed-by-hand' >"$TMP/extra/bare-1.0.0.txt"
run "a committed text for it" 0 ""
has "that text is in the file" reviewed-by-hand
mv "$TMP/extra/bare-1.0.0.txt" "$TMP/extra/bare-0.9.0.txt"
run "a text for another version does not count" 1 "bare 1.0.0: no licence text"

reset
crate copyleft GPL-3.0-only
echo text >"$TMP/reg/copyleft/LICENSE"
run "a licence deny.toml does not allow" 1 "copyleft 1.0.0: licence not allowed"
reset
crate both 'MIT AND GPL-3.0-only'
echo text >"$TMP/reg/both/LICENSE"
run "AND needs both allowed" 1 "both 1.0.0: licence not allowed"
reset
crate nothing ''
echo text >"$TMP/reg/nothing/LICENSE"
run "no declared licence" 1 "nothing 1.0.0: licence not allowed"

reset
crate native MIT cc
echo text >"$TMP/reg/native/LICENSE"
run "native code nobody has listed" 1 "native 1.0.0: native code"
reset
crate linked MIT "" z
echo text >"$TMP/reg/linked/LICENSE"
run "a linked library nobody has listed" 1 "linked 1.0.0: native code"

reset
crate zstd-sys MIT cc zstd
mkdir "$TMP/reg/zstd-sys/zstd"
echo wrapper >"$TMP/reg/zstd-sys/LICENSE"
run "zstd without the C code's licence" 1 "zstd/LICENSE is missing"
echo zstd-bsd >"$TMP/reg/zstd-sys/zstd/LICENSE"
echo zstd-gpl >"$TMP/reg/zstd-sys/zstd/COPYING"
run "zstd with it" 0 ""
has "the C code's text" zstd-bsd
lacks "not the GPL alternative" zstd-gpl
reset
crate lz4-sys MIT cc lz4
echo wrapper >"$TMP/reg/lz4-sys/LICENSE"
mkdir -p "$TMP/reg/lz4-sys/liblz4/lib" "$TMP/reg/lz4-sys/liblz4/programs" "$TMP/reg/lz4-sys/liblz4/contrib/debian"
echo lz4-bsd >"$TMP/reg/lz4-sys/liblz4/lib/LICENSE"
echo lz4-program-gpl >"$TMP/reg/lz4-sys/liblz4/programs/COPYING"
echo lz4-packaging >"$TMP/reg/lz4-sys/liblz4/contrib/debian/copyright"
run "lz4" 0 ""
has "the library's text" lz4-bsd
lacks "not the command line program's" lz4-program-gpl
lacks "not the packaging's" lz4-packaging

reset
crate dual 'MIT OR GPL-2.0-only'
printf '                    GNU GENERAL PUBLIC LICENSE\n                       Version 2, June 1991\n' >"$TMP/reg/dual/COPYING"
run "a GPL text nobody has decided about" 1 "dual 1.0.0: COPYING is the GPL"
[ "$FAILS" -eq 0 ]
