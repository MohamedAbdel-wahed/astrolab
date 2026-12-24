# Shared by scripts/cross_adapter.sh and scripts/daemon_kill.sh: tools and builds. Source it with
# ROOT and WORK (a temporary directory) set.

die() { echo "FAIL: $*"; exit 1; }

need() {
  local tool
  for tool in "$@"; do command -v "$tool" >/dev/null 2>&1 || die "missing tool: $tool"; done
}

# Sets ENGINE (the real engine binary), GO_HELPER and PHP_HELPER, building what is missing. With
# AST_FOR=php the Go adapter is neither built nor needed, and with AST_FOR=go the PHP one is not.
build_common() {
  local for=${AST_FOR:-all}
  need cargo python3 timeout awk diff grep
  TARGET=${CARGO_TARGET_DIR:-$ROOT/target}
  cargo build -q -p astrolab-engine --target-dir "$TARGET" || die "cargo build of the engine"
  ENGINE=$TARGET/debug/astrolab
  [ -x "$ENGINE" ] || die "no engine binary at target/debug/astrolab"

  GO_HELPER='' PHP_HELPER=''
  if [ "$for" != php ]; then build_go; fi
  if [ "$for" != go ]; then build_php; fi
}

build_go() {
  need go
  # Built inside the adapter's module through an overlay: no second go.mod to keep in step, and
  # nothing is written under adapters/.
  printf '{"Replace":{"%s":"%s"}}\n' "$ROOT/adapters/go/zz_crossadapter/main.go" \
    "$ROOT/scripts/cross_adapter/go/main.go" >"$WORK/overlay.json"
  GO_HELPER=$WORK/go-helper
  go -C "$ROOT/adapters/go" build -overlay="$WORK/overlay.json" -o "$GO_HELPER" ./zz_crossadapter ||
    die "go build of the helper"
}

build_php() {
  need php composer
  if [ ! -f "$ROOT/adapters/laravel-php/vendor/autoload.php" ]; then
    composer install -q --no-interaction --no-progress -d "$ROOT/adapters/laravel-php" ||
      die "composer install"
  fi
  PHP_HELPER=$ROOT/scripts/cross_adapter/php/helper.php
}
