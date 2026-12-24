#!/usr/bin/env bash
# install.sh: what it detects, what it runs, and what it refuses. composer, go, cargo, php artisan
# and the downloads are stand-ins; detection of composer.json uses the real php where there is one.
set -uo pipefail
ROOT=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
SH=$(command -v dash || command -v sh)
TMP=$(mktemp -d) || exit 2
trap 'rm -rf "$TMP"' EXIT
FAILS=0
V=$(sed -n 's/^VERSION=//p' "$ROOT/install.sh")
O=$(sed -n 's/^RUST_GO_VERSION=//p' "$ROOT/install.sh")
P=$(sed -n 's/^PHP_VERSION=//p' "$ROOT/install.sh")
BIN=$TMP/bin
REL=$TMP/release
mkdir -p "$BIN" "$REL"
for v in "$V" "$O"; do printf 'engine\n' >"$REL/astrolab-$v-linux-x86_64"; done
sums() { (cd "$REL" && sha256sum astrolab-*-linux-x86_64 >SHA256SUMS); }
sums
SUM=$(head -n1 "$REL/SHA256SUMS" | cut -d' ' -f1)
# Stand-ins log what they were asked to do.
for tool in composer go cargo; do
  # shellcheck disable=SC2016 # expanded by the stub
  printf '#!/bin/sh\necho "%s $*" >>"$LOG"\ncase "$1" in "${FAIL_ON:-none}") echo "boom: it does not build"; exit 1 ;; esac\n' "$tool" >"$BIN/$tool"
done
REAL_PHP=$(command -v php || true)
cat >"$BIN/php" <<STUB
#!/bin/sh
if [ "\$1" = artisan ]; then echo "php \$*" >>"\$LOG"
  if [ -n "\${WARNS-}" ] && [ "\$2" = astrolab:install ]; then
    printf '\n   INFO  Storage directories ready.\n\n   WARN  The dashboard is off: it is set\n  to false.\n\n   INFO  Written.\n'
  fi
  [ "\$2" != astrolab:doctor ] || exit \${DOCTOR_STATUS:-0}; exit 0; fi
exec "$REAL_PHP" "\$@"
STUB
# shellcheck disable=SC2016
printf '#!/bin/sh\nfor a; do out=${prev_o:+$a}; [ -z "$out" ] || dest=$out; prev_o=; [ "$a" != -o ] || prev_o=1; url=$a; done\necho "curl $url" >>"$LOG"\ncp "$REL/${url##*/}" "$dest"\n' >"$BIN/curl"
# shellcheck disable=SC2016
printf '#!/bin/sh\ncase $1 in -s) echo "${FAKE_OS:-Linux}" ;; -m) echo "${FAKE_ARCH:-x86_64}" ;; esac\n' >"$BIN/uname"
chmod +x "$BIN"/*

project() { rm -rf "${TMP:?}/p" && mkdir "$TMP/p"; }
php_project() {
  printf '{"require": {"laravel/framework": "^12.0"}}\n' >"$TMP/p/composer.json"
  printf 'APP_NAME=x' >"$TMP/p/.env"
}
go_project() { printf 'module app\n\ngo 1.27\n\nrequire (\n\tgo.laravel.com v0.5.0 // the framework\n)\n' >"$TMP/p/go.mod"; }
rust_project() { printf '[package]\nname = "app"\n\n[dependencies]\nlaravel = { package = "laravel-rust", version = "=0.5.0" }\n' >"$TMP/p/Cargo.toml"; }

# install <args...>: runs the script in the project, sets OUT and RC.
install() {
  : >"$TMP/log"
  OUT=$(cd "$TMP/p" && PATH=$BIN:$PATH LOG=$TMP/log REL=$REL setsid -w "$SH" "$ROOT/install.sh" --yes "$@" </dev/null 2>&1)
  RC=$?
}
check() { # description, command...
  if "${@:2}"; then echo "ok   $1"; else
    echo "FAIL $1: status $RC: $OUT: $(cat "$TMP/log")"
    FAILS=$((FAILS + 1))
  fi
}
status() { [ "$RC" -eq "$1" ]; }
said() { grep -qF -- "$1" <<<"$OUT"; }
ran() { grep -qF -- "$1" "$TMP/log"; }
ran_nothing() { [ ! -s "$TMP/log" ]; }
snapshot() { (cd "$TMP/p" && find . -type f -exec sha256sum {} + | sort && find . | sort); }
unchanged() { [ "$(snapshot)" = "$BEFORE" ]; }

check "its version is the engine's" test "$V" = \
  "$(awk -F'"' '/^\[/ { p = ($0 == "[package]") } p && /^version/ { print $2; exit }' "$ROOT/engine/Cargo.toml")"

if [ -n "$REAL_PHP" ]; then
  project && php_project
  install
  check "PHP: succeeds" status 0
  check "PHP: takes the newest engine" ran "releases/download/v$V/astrolab-$V-linux-x86_64"
  check "PHP: requires this version" ran "composer require mohamedabdel-wahed/laravel-astrolab:$P"
  check "PHP: install and doctor" ran "php artisan astrolab:doctor"
  check "PHP: the engine is executable" test -x "$TMP/p/storage/astrolab/bin/astrolab"
  check "PHP: its checksum is in .env" grep -qx "ASTROLAB_BINARY_SHA256=$SUM" "$TMP/p/.env"
  check "PHP: the line before it is intact" grep -qx "APP_NAME=x" "$TMP/p/.env"
  check "PHP: storage/astrolab/.gitignore" test "$(cat "$TMP/p/storage/astrolab/.gitignore")" = "$(printf '*\n!.gitignore')"
  check "PHP: the summary says so" said "gets a .gitignore"
  check "PHP: another user can start the engine" test "$(stat -c %a "$TMP/p/storage/astrolab" "$TMP/p/storage/astrolab/bin" | tr '\n' ' ')" = "755 755 "
  check "PHP: says how to choose the password" said "php artisan astrolab:password"
  check "PHP: says where to go" said "Open /astrolab on your site."
  check "PHP: no download left behind" test -z "$(find "$TMP/p" -name '.download.*')"
  BEFORE=$(snapshot)
  install
  check "a second run succeeds" status 0
  check "a second run changes nothing" unchanged

  sed -i 's/^ASTROLAB_BINARY_SHA256=.*/ASTROLAB_BINARY_SHA256=mine/' "$TMP/p/.env"
  install
  check "a changed checksum is kept" grep -qx "ASTROLAB_BINARY_SHA256=mine" "$TMP/p/.env"
  check "and the right line is printed" said "ASTROLAB_BINARY_SHA256=$SUM"

  project && php_project
  export WARNS=1
  install
  unset WARNS
  check "PHP: a warning of a step that succeeded is shown" said "WARN  The dashboard is off: it is set"
  check "PHP: with the line it wraps onto" said "to false."
  check "PHP: and nothing else of its output" test "$(grep -c 'INFO' <<<"$OUT")" = 0

  project && php_project
  export DOCTOR_STATUS=1
  install
  unset DOCTOR_STATUS
  check "a failing doctor fails the run" status 1

  project && php_project
  BEFORE=$(snapshot)
  install --dry-run
  check "--dry-run succeeds and names the steps" said "add mohamedabdel-wahed/laravel-astrolab"
  check "--dry-run downloads and runs nothing" ran_nothing
  check "--dry-run changes nothing" unchanged

  project && php_project
  printf '%064d  astrolab-%s-linux-x86_64\n' 0 "$V" >"$REL/SHA256SUMS"
  install
  check "a wrong checksum is refused" status 1
  check "and nothing is run" test "$(grep -vc '^curl ' "$TMP/log")" = 0
  check "and no binary or download stays" test -z "$(find "$TMP/p/storage" -type f ! -name .gitignore)"
  check "and .env is as it was" test "$(cat "$TMP/p/.env")" = APP_NAME=x
  sums

  project && php_project
  echo 'ASTROLAB_BINARY=/usr/local/bin/astrolab' >"$TMP/p/.env"
  install
  check "a binary path outside the project is refused" status 1
  check "without running anything" ran_nothing

  project && php_project
  FAKE_OS=Darwin install
  check "macOS is refused" said "Linux only"
  check "without running anything" ran_nothing
  FAKE_ARCH=riscv64 install
  check "another processor is refused" status 1

  project && printf '{"require": {"laravel/framework": "^12.0"},}\n' >"$TMP/p/composer.json"
  go_project
  install
  check "a broken composer.json stops everything" status 1
  check "before anything runs" ran_nothing

  project && php_project && go_project && rust_project
  install
  check "several kinds: all installed" test "$(grep -cE '^(composer require|go get|cargo add)' "$TMP/log")" = 3
  check "and one engine download" test "$(grep -c '^curl ' "$TMP/log")" = 2
else
  echo "ok   skipped PHP cases: no php here"
fi

# In a git repository, nothing under storage/astrolab but the .gitignore is left to commit.
in_git() { git -C "$TMP/p" status --porcelain --untracked-files=all -- storage/astrolab | tr -d '\n'; }
git_project() { project && go_project && git init -q "$TMP/p"; }
git_project
install
check "git: only the .gitignore is seen" test "$(in_git)" = "?? storage/astrolab/.gitignore"
git_project
FAIL_ON="get" install
check "git: also when the install stops after the engine" test "$(in_git)" = "?? storage/astrolab/.gitignore"
git_project && mkdir -p "$TMP/p/storage/astrolab" && echo mine >"$TMP/p/storage/astrolab/.gitignore"
install
check "git: a .gitignore that is there is kept" test "$(cat "$TMP/p/storage/astrolab/.gitignore")" = mine
git_project && echo 'ASTROLAB_BINARY=bin/astrolab' >"$TMP/p/.env"
install
check "git: nothing written there for a binary elsewhere" test ! -e "$TMP/p/storage/astrolab/.gitignore"

# The standard skeletons' registration places.
go_skeleton() {
  go_project
  mkdir -p "$TMP/p/bootstrap"
  printf 'package main\n' >"$TMP/p/main.go"
  printf 'module-sum\n' >"$TMP/p/go.sum"
  printf 'package bootstrap\n\nimport (\n\tlaravel "go.laravel.com"\n\n\t"app/routes"\n)\n\nfunc Options() laravel.Options {\n\treturn laravel.Options{\n%b\t\tRoutes: laravel.Routes{Web: routes.Web},\n\t}\n}\n' "${1-}" >"$TMP/p/bootstrap/app.go"
}
rust_skeleton() {
  rust_project
  mkdir -p "$TMP/p/src"
  printf 'pub fn configure() -> ApplicationBuilder {\n    Application::configure()\n%b        .with_auth(|_, _| {})\n}\n' "${1-}" >"$TMP/p/src/app.rs"
}
formatted() { ! command -v gofmt >/dev/null || [ -z "$(gofmt -l "$TMP/p/bootstrap/app.go")" ]; }
line() { grep -cF -- "$1" "$TMP/p/$2"; }
go_sums() { cat "$TMP/p/bootstrap/app.go" "$TMP/p/go.mod" "$TMP/p/go.sum" | sha256sum; }

project && go_skeleton
install
check "Go: succeeds" status 0
check "Go: gets the module at this version" ran "go get github.com/MohamedAbdel-wahed/laravel-astrolab/adapters/go@v$O"
check "Go: takes the engine of that version" ran "releases/download/v$O/astrolab-$O-linux-x86_64"
check "Go: registers the package" test "$(line 'Packages: []laravel.Package{astrolab.NewPackage()},' bootstrap/app.go)" = 1
check "Go: imports it" test "$(line 'astrolab "github.com/MohamedAbdel-wahed/laravel-astrolab/adapters/go"' bootstrap/app.go)" = 1
check "Go: the file stays gofmt-formatted" formatted
check "Go: checks the build, then installs and doctors" test "$(grep -E '^go (build|run)' "$TMP/log" | tr '\n' ' ')" = "go build ./... go run . astrolab:install go run . astrolab:doctor "
BEFORE=$(snapshot)
install
check "Go: a second run changes nothing" unchanged

project && go_skeleton '\t\tPackages: []laravel.Package{other.New()},\n'
install
check "Go: joins a list that is there" test "$(line 'laravel.Package{astrolab.NewPackage(), other.New()},' bootstrap/app.go)" = 1
project && go_skeleton '\t\tPackages: []laravel.Package{\n\t\t\tother.New(),\n\t\t},\n'
install
check "Go: joins a list of several lines" test "$(grep -cx "$(printf '\t\t\t')astrolab.NewPackage()," "$TMP/p/bootstrap/app.go")" = 1
check "Go: still formatted" formatted

project && go_skeleton
SUMS=$(go_sums)
export FAIL_ON=build
install
unset FAIL_ON
check "Go: a build that fails after the edit fails the run" status 1
check "Go: says why" said "boom: it does not build"
check "Go: the files are back byte for byte" test "$(go_sums)" = "$SUMS"
check "Go: and prints the line to add" said "Packages: []laravel.Package{astrolab.NewPackage()},"
check "Go: no temporary files stay" test -z "$(find "$TMP/p" -name '.astrolab-install.*' -o -name '.download.*')"

project && go_project && printf 'package main\n' >"$TMP/p/main.go"
install
check "Go: unrecognised, installs the rest" ran "go get"
check "Go: unrecognised, prints the line" said "Packages: []laravel.Package{astrolab.NewPackage()},"
check "Go: unrecognised, succeeds" status 0
check "Go: unrecognised, edits no code" test "$(cat "$TMP/p/main.go")" = "package main"

project && rust_skeleton
FAKE_OS=Darwin install
check "Rust: needs no engine, on any system" status 0
check "Rust: adds the crate" ran "cargo add --manifest-path Cargo.toml laravel-astrolab@=$O"
check "Rust: registers the provider" test "$(line 'providers.add(astrolab_laravel::AstrolabServiceProvider::default());' src/app.rs)" = 1
check "Rust: runs the doctor" ran "cargo run --manifest-path Cargo.toml -- astrolab:doctor"
check "Rust: downloads nothing" test "$(grep -c '^curl ' "$TMP/log")" = 0
BEFORE=$(snapshot)
install
check "Rust: a second run changes nothing" unchanged

project && rust_skeleton '        .with_providers(|providers| {\n        })\n'
install
check "Rust: joins providers that are there" test "$(line 'AstrolabServiceProvider' src/app.rs)" = 1
check "Rust: with no second with_providers" test "$(line 'with_providers' src/app.rs)" = 1

project && rust_skeleton
SUMS=$(sha256sum <"$TMP/p/src/app.rs")
export FAIL_ON=check
install
unset FAIL_ON
check "Rust: a failing cargo check fails the run" status 1
check "Rust: and the file is back byte for byte" test "$(sha256sum <"$TMP/p/src/app.rs")" = "$SUMS"
check "Rust: and no lock file is left" test ! -e "$TMP/p/Cargo.lock"

project && rust_project
mkdir "$TMP/p/src" && echo 'fn main() {}' >"$TMP/p/src/main.rs"
install
check "Rust: unrecognised, prints the line" said "providers.add(astrolab_laravel::AstrolabServiceProvider::default());"
check "Rust: unrecognised, succeeds without editing" test "$RC:$(cat "$TMP/p/src/main.rs")" = "0:fn main() {}"

# The one question, on a real terminal (a pseudo-terminal), with the script on standard input.
cat >"$TMP/ask.py" <<'PY'
import os, pty, sys
shell, script, answer = sys.argv[1:]
pid, terminal = pty.fork()
if pid == 0:
    os.dup2(os.open(script, os.O_RDONLY), 0)
    os.execv(shell, [shell])
seen, asked = b"", False
while True:
    try:
        got = os.read(terminal, 4096)
    except OSError:
        break
    if not got:
        break
    seen += got
    if not asked and b"[Y/n]" in seen:
        os.write(terminal, answer.encode() + b"\n")
        asked = True
sys.stdout.write(seen.decode(errors="replace"))
sys.exit(os.waitstatus_to_exitcode(os.waitpid(pid, 0)[1]))
PY
ask() {
  : >"$TMP/log"
  OUT=$(cd "$TMP/p" && PATH=$BIN:$PATH LOG=$TMP/log REL=$REL timeout 60 python3 -I "$TMP/ask.py" "$SH" "$ROOT/install.sh" "$1" </dev/null)
  RC=$?
}
project && go_skeleton
BEFORE=$(snapshot)
ask n
check "asked: no changes nothing" unchanged
check "asked: no runs nothing" ran_nothing
check "asked: no exits 1" status 1
check "the summary shows the lines before asking" said "Packages: []laravel.Package{astrolab.NewPackage()},"
ask ""
check "asked: enter means yes" ran "go run . astrolab:doctor"
check "asked: once" test "$(grep -o 'Install Astrolab' <<<"$OUT" | wc -l)" = 1
check "a terminal gets colour" said "$(printf '\033[32m')"
project && go_skeleton
NO_COLOR=1 ask ""
check "NO_COLOR: no colour" test "$(grep -c "$(printf '\033\\[')" <<<"$OUT")" = 0
project && go_skeleton
BEFORE=$(snapshot)
: >"$TMP/log"
OUT=$(cd "$TMP/p" && PATH=$BIN:$PATH LOG=$TMP/log REL=$REL setsid -w "$SH" <"$ROOT/install.sh" 2>&1)
RC=$?
check "no terminal, no --yes: refused" said "--yes"
check "no terminal, no --yes: nothing changed" unchanged
check "no terminal, no --yes: nothing run" ran_nothing

# Rust manifests that do or do not depend on laravel-rust.
yes() { project && printf '%b' "$2" >"$TMP/p/Cargo.toml" && install --dry-run && check "Rust: $1" said "Found Laravel Rust"; }
no() { project && printf '%b' "$2" >"$TMP/p/Cargo.toml" && install --dry-run && check "not Rust: $1" said "no Laravel application"; }
P='[package]\nname = "a"\n'
yes "a plain name" "${P}[dependencies]\nlaravel-rust = \"0.5\"\n"
yes "a dependency table" "${P}[dependencies.laravel]\nversion = \"0.5\"\npackage = \"laravel-rust\"\n"
yes "a target's dependencies" "${P}[target.'cfg(unix)'.dependencies]\nlaravel-rust = \"0.5\"\n"
yes "from the workspace" "${P}[dependencies]\nlaravel.workspace = true\n[workspace.dependencies]\nlaravel = { package = \"laravel-rust\", version = \"0.5\" }\n"
yes "after a multi-line array" "${P}[dependencies]\nx = { version = \"1\", features = [\n  \"a\",\n] }\nlaravel-rust = \"0.5\"\n"
no "a comment" "${P}[dependencies]\n# laravel-rust = \"0.5\"\nserde = \"1\" # laravel-rust\n"
no "dev-dependencies" "${P}[dev-dependencies]\nlaravel-rust = \"0.5\"\n"
no "build-dependencies" "${P}[build-dependencies.laravel-rust]\nversion = \"0.5\"\n"
no "a longer name" "${P}[dependencies]\nlaravel-rust-macros = \"0.5\"\n"
no "a string elsewhere" "${P}[package.metadata]\nnote = \"\"\"\n[dependencies]\nlaravel-rust = \"0.5\"\n\"\"\"\n"
no "nonsense" "laravel-rust {{{\n"

# A virtual workspace.
project
printf '[workspace]\nmembers = ["web", "tool"]\n[workspace.dependencies]\nlaravel = { package = "laravel-rust", version = "0.5" }\n' >"$TMP/p/Cargo.toml"
mkdir "$TMP/p/web" "$TMP/p/tool"
printf '%b[dependencies]\nlaravel = { workspace = true }\n' "$P" >"$TMP/p/web/Cargo.toml"
printf '%b' "$P" >"$TMP/p/tool/Cargo.toml"
install
check "workspace: the member that uses it" ran "cargo add --manifest-path web/Cargo.toml"
cp "$TMP/p/web/Cargo.toml" "$TMP/p/tool/Cargo.toml"
install
check "workspace: two members are refused" status 1
check "naming them" said "tool/Cargo.toml"

# Other look-alikes.
project && printf 'module app\n// require go.laravel.com v0.5.0\nreplace go.laravel.com => ../x\nrequire go.laravel.computer v1.0.0\n' >"$TMP/p/go.mod"
install
check "not Go: comment, replace, longer name" said "no Laravel application"
if [ -n "$REAL_PHP" ]; then
  project && printf '{"require-dev": {"laravel/framework": "^12.0"}}\n' >"$TMP/p/composer.json"
  install
  check "not PHP: require-dev only" said "no Laravel application"
fi
project
BEFORE=$(snapshot)
install
check "an empty directory: exit 1" status 1
check "an empty directory: says what was looked for" said "go.laravel.com required in go.mod"
check "an empty directory: unchanged" unchanged

# A download cut anywhere runs nothing.
project && go_project
size=$(wc -c <"$ROOT/install.sh")
cut_ok=1
for n in 200 2000 5000 $((size / 2)) $((size - 200)) $((size - 10)); do
  : >"$TMP/log"
  (cd "$TMP/p" && head -c "$n" "$ROOT/install.sh" | PATH=$BIN:$PATH LOG=$TMP/log REL=$REL setsid -w "$SH" -s -- --yes >/dev/null 2>&1)
  [ ! -s "$TMP/log" ] && [ ! -e "$TMP/p/storage" ] || cut_ok=0
done
check "a cut script runs nothing" test "$cut_ok" = 1
: >"$TMP/log"
(cd "$TMP/p" && PATH=$BIN:$PATH LOG=$TMP/log REL=$REL setsid -w "$SH" -s -- --yes <"$ROOT/install.sh" >/dev/null 2>&1)
check "piped whole, it runs" ran "go get"

[ "$FAILS" -eq 0 ]
