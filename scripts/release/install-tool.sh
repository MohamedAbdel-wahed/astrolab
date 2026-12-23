#!/usr/bin/env bash
# Downloads pinned tools (tools.txt), checks each sha256, and unpacks into <dir>.
# Usage: install-tool.sh <dir> <name>...    The binaries end up in <dir>/bin.
# Nothing outside <dir> is written.
set -euo pipefail
HERE=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
LIST=${TOOLS_LIST:-$HERE/tools.txt}
[ $# -ge 2 ] || { echo "usage: install-tool.sh <dir> <name>..." >&2; exit 2; }
DIR=$1
shift
mkdir -p "$DIR/bin"
DIR=$(cd "$DIR" && pwd)

for name in "$@"; do
  line=$(awk -v n="$name" '$1 == n { print $2, $3 }' "$LIST")
  [ -n "$line" ] || { echo "install-tool: unknown tool: $name" >&2; exit 2; }
  read -r want url <<<"$line"
  work=$(mktemp -d "$DIR/.$name.XXXXXX")
  file=$work/${url##*/}
  curl --fail --silent --show-error --location --proto '=https' --tlsv1.2 --retry 3 -o "$file" "$url"
  got=$(sha256sum "$file")
  got=${got%% *}
  if [ "$got" != "$want" ]; then
    echo "install-tool: sha256 of $name is $got, expected $want" >&2
    rm -rf "$work"
    exit 1
  fi
  out=$DIR/$name
  rm -rf "$out"
  mkdir "$out"
  case $file in
    *.tar.gz | *.tgz | *.tar.xz) tar -xf "$file" -C "$out" --no-same-owner ;;
    *) install -m 0755 "$file" "$out/$name" ;;
  esac
  rm -rf "$work"
  # A link rather than a copy: zig finds its library next to its real path.
  found=$(find "$out" -type f -name "$name" -perm -u+x | head -n 1)
  [ -n "$found" ] || { echo "install-tool: no $name binary inside the download" >&2; exit 1; }
  ln -sfn "$found" "$DIR/bin/$name"
  if [ "$name" = uv ]; then ln -sfn "$(dirname "$found")/uvx" "$DIR/bin/uvx"; fi
  echo "installed $name"
done
