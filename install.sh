#!/bin/sh
# Installs Astrolab in the Laravel application of the current directory:
#
#   curl -fsSL https://github.com/MohamedAbdel-wahed/laravel-astrolab/releases/latest/download/install.sh | sh
#
# It finds out whether the application is Laravel (PHP), Laravel Rust or Laravel Go, adds the
# package of this script's version, puts the engine binary in place for PHP and Go, and runs the
# adapter's own install and doctor commands. It asks nothing, never uses sudo, writes only inside
# the project (your package manager keeps its own caches), and never edits your code.
# `sh install.sh --dry-run` only prints the steps.
#
# Everything is inside functions and main is called on the last line, so a cut download runs nothing.

VERSION=0.1.0
RELEASE_URL=https://github.com/MohamedAbdel-wahed/laravel-astrolab/releases/download/v$VERSION
PHP_PACKAGE=mohamedabdel-wahed/laravel-astrolab
GO_MODULE=github.com/MohamedAbdel-wahed/laravel-astrolab/adapters/go
RUST_CRATE=laravel-astrolab

say() { printf '%s\n' "$*"; }
fail() {
    printf 'astrolab: %s\n' "$*" >&2
    exit 1
}
need() {
    command -v "$1" >/dev/null 2>&1 || fail "$1 is needed and was not found. Install it and run this again; nothing was changed."
}
# run <command...>: prints it, and runs it unless this is a dry run.
run() {
    say "+ $*"
    [ "$DRY" = 1 ] || "$@" </dev/null
}

# Is this a Laravel (PHP) application? Only "require" counts.
detect_php() {
    PHP=
    [ -f composer.json ] || return 0
    need php
    # shellcheck disable=SC2016 # PHP, not shell
    php -r '$c = json_decode((string) file_get_contents($argv[1]), true);
        if (!is_array($c)) { exit(4); }
        exit(isset($c["require"]["laravel/framework"]) ? 0 : 3);' composer.json </dev/null >/dev/null 2>&1
    case $? in
        0) PHP=1 ;;
        3) ;;
        *) fail "composer.json could not be read as JSON; nothing was changed." ;;
    esac
}

# Is this a Laravel Go application? A require of go.laravel.com, not a comment or a replace.
detect_go() {
    GO=
    [ -f go.mod ] || return 0
    if awk '
        { sub(/\/\/.*/, "") }
        block && $1 == ")" { block = 0; next }
        block { if ($1 == "go.laravel.com") found = 1; next }
        $1 == "require" && $2 == "(" { block = 1; next }
        $1 == "require(" { block = 1; next }
        $1 == "require" && $2 == "go.laravel.com" { found = 1 }
        END { exit !found }
    ' go.mod; then GO=1; fi
}

# cargo_deps <Cargo.toml>: one line for each normal or workspace dependency,
# "<dep|ws> <name in the manifest> <package> <1 if workspace = true>", and "package" if the
# manifest is itself a package.
cargo_deps() {
    awk '
    # The line without its comment; depth counts the brackets left open outside strings.
    function clean(line,    i, c, q, out) {
        out = ""; q = ""
        for (i = 1; i <= length(line); i++) {
            c = substr(line, i, 1)
            if (q == "") {
                if (c == "#") break
                if (c == "\"" || c == "\047") q = c
                else if (c == "[" || c == "{") depth++
                else if (c == "]" || c == "}") depth--
            } else if (c == "\\" && q == "\"") { out = out c substr(line, i + 1, 1); i++; continue }
            else if (c == q) q = ""
            out = out c
        }
        return out
    }
    function bare(s) { gsub(/[ \t"\047]/, "", s); return s }
    function note(k, a, p, w) {
        if (!((k " " a) in seen)) { seen[k " " a] = 1; order[++n] = k " " a; pkg[k " " a] = a; ws[k " " a] = 0 }
        if (p != "") pkg[k " " a] = p
        if (w) ws[k " " a] = 1
    }
    function value(s) { sub(/^[^=]*=[ \t]*["\047]/, "", s); sub(/["\047].*/, "", s); return s }
    multi != "" { if (index($0, multi)) multi = ""; next }
    {
        if (split($0, parts, "\"\"\"") == 2) { multi = "\"\"\""; next }
        if (split($0, parts, "\047\047\047") == 2) { multi = "\047\047\047"; next }
        start = depth
        line = clean($0)
        sub(/^[ \t]+/, "", line); sub(/[ \t\r]+$/, "", line)
        if (line == "") next
        if (start == 0 && line ~ /^\[.*\]$/) {
            depth = 0
            name = bare(line); gsub(/^\[+|\]+$/, "", name)
            kind = ""; alias = ""
            if (name == "package") print "package"
            if (name ~ /^(dependencies|target\..*\.dependencies)$/) kind = "dep"
            else if (name == "workspace.dependencies") kind = "ws"
            else if (name ~ /^(dependencies|target\..*\.dependencies)\.[^.]+$/) { kind = "dep"; alias = name; sub(/.*\./, "", alias); note(kind, alias, "", 0) }
            else if (name ~ /^workspace\.dependencies\.[^.]+$/) { kind = "ws"; alias = name; sub(/.*\./, "", alias); note(kind, alias, "", 0) }
            next
        }
        if (start != 0 || kind == "" || line !~ /=/) next
        key = line; sub(/=.*/, "", key); key = bare(key)
        rest = line; sub(/^[^=]*=[ \t]*/, "", rest)
        if (alias != "") {
            if (key == "package") note(kind, alias, value(line), 0)
            if (key == "workspace" && rest == "true") note(kind, alias, "", 1)
            next
        }
        a = key; field = ""
        if (index(key, ".")) { a = substr(key, 1, index(key, ".") - 1); field = substr(key, index(key, ".") + 1) }
        p = ""
        if (field == "package") p = value(line)
        else if (match(rest, /package[ \t]*=[ \t]*["\047][^"\047]+/)) p = value(substr(rest, RSTART))
        note(kind, a, p, (field == "workspace" && rest == "true") || rest ~ /workspace[ \t]*=[ \t]*true/)
    }
    END { for (i = 1; i <= n; i++) print order[i], pkg[order[i]], ws[order[i]] }
    ' "$1"
}

# uses_laravel_rust <Cargo.toml> <names workspace.dependencies gives laravel-rust>
uses_laravel_rust() {
    cargo_deps "$1" | awk -v names=" $2 " '
        $1 == "dep" && ($3 == "laravel-rust" || ($4 == 1 && index(names, " " $2 " "))) { found = 1 }
        END { exit !found }'
}

# Is this a Laravel Rust application? Sets RUST_MANIFEST to the package to add the crate to.
detect_rust() {
    RUST=
    RUST_MANIFEST=
    [ -f Cargo.toml ] || return 0
    deps=$(cargo_deps Cargo.toml)
    names=$(say "$deps" | awk '$1 == "ws" && $3 == "laravel-rust" { print $2 }' | tr '\n' ' ')
    if say "$deps" | grep -qx package; then
        if [ -n "$names" ] || uses_laravel_rust Cargo.toml ""; then
            RUST=1
            RUST_MANIFEST=Cargo.toml
        fi
        return 0
    fi
    [ -n "$names" ] || return 0
    # A workspace without a package of its own: the member that uses Laravel Rust.
    members=
    count=0
    for manifest in */Cargo.toml */*/Cargo.toml; do
        case $manifest in target/* | vendor/*) continue ;; esac
        [ -f "$manifest" ] || continue
        if uses_laravel_rust "$manifest" "$names"; then
            members="$members $manifest"
            RUST_MANIFEST=$manifest
            count=$((count + 1))
        fi
    done
    [ "$count" = 1 ] || fail "this Cargo workspace has $count packages that use laravel-rust:$members. Run the installer where one package is, or: cargo add -p <name> $RUST_CRATE@=$VERSION. Nothing was changed."
    RUST=1
}

# env_value <name>: its value in .env, without quotes.
env_value() {
    [ -f .env ] || return 0
    awk -v name="$1" '
        index($0, name "=") == 1 { v = substr($0, length(name) + 2); sub(/\r$/, "", v); gsub(/^["\047]|["\047]$/, "", v); last = v }
        END { print last }' .env
}

sha_of() { sha256sum "$1" | awk '{ print $1 }'; }

# Where the adapter looks for the engine, inside this project.
binary_path() {
    BINARY=$(env_value ASTROLAB_BINARY)
    [ -n "$BINARY" ] || BINARY=storage/astrolab/bin/astrolab
    case $BINARY in
        *..*) fail "ASTROLAB_BINARY in .env contains '..'; set a path inside the project. Nothing was changed." ;;
        "$PWD"/*) ;;
        /*) fail "ASTROLAB_BINARY in .env is outside this project ($BINARY); this installer writes only inside it. Nothing was changed." ;;
    esac
}

# Downloads the engine next to its place and checks it. Nothing is made executable before the
# checksum matches.
fetch_engine() {
    name=astrolab-$VERSION-linux-$ARCH
    dir=$(dirname "$BINARY")
    say "+ download $RELEASE_URL/$name and SHA256SUMS, check, and put it at $BINARY"
    [ "$DRY" = 0 ] || return 0
    (umask 027 && mkdir -p "$dir") || fail "could not create $dir"
    TMP=$(mktemp -d "$dir/.download.XXXXXX") || fail "could not create a temporary directory in $dir"
    trap 'rm -rf "$TMP"' EXIT
    trap 'exit 1' HUP INT TERM
    for file in "$name" SHA256SUMS; do
        curl -fsSL --retry 2 -o "$TMP/$file" "$RELEASE_URL/$file" </dev/null || fail "could not download $RELEASE_URL/$file"
    done
    want=$(awk -v name="$name" '$2 == name || $2 == "*" name { print $1 }' "$TMP/SHA256SUMS")
    got=$(sha_of "$TMP/$name")
    [ "${#want}" = 64 ] && [ "$want" = "$got" ] ||
        fail "the downloaded engine does not match SHA256SUMS; it was deleted and nothing was installed."
    SHA=$got
}

place_engine() {
    [ "$DRY" = 0 ] || return 0
    OLD_SHA=
    [ ! -f "$BINARY" ] || OLD_SHA=$(sha_of "$BINARY")
    downloaded=$TMP/astrolab-$VERSION-linux-$ARCH
    chmod 0755 "$downloaded" || fail "could not make the engine executable"
    mv -f "$downloaded" "$BINARY" || fail "could not put the engine at $BINARY"
    say "engine $VERSION is at $BINARY (SHA-256 checked)"
}

# Records the checksum in .env. A value this installer did not put there is left alone.
record_checksum() {
    if [ "$DRY" = 1 ]; then
        say "+ set ASTROLAB_BINARY_SHA256 in .env"
        return 0
    fi
    line=ASTROLAB_BINARY_SHA256=$SHA
    if [ ! -f .env ]; then
        TODO="$TODO
Set this in the application's environment:  $line"
        return 0
    fi
    have=$(env_value ASTROLAB_BINARY_SHA256)
    if ! grep -q '^ASTROLAB_BINARY_SHA256=' .env; then
        [ -z "$(tail -c 1 .env)" ] || printf '\n' >>.env
        printf '%s\n' "$line" >>.env
    elif [ -z "$have" ] || [ "$have" = "$OLD_SHA" ]; then
        sed "s/^ASTROLAB_BINARY_SHA256=.*/$line/" .env >"$TMP/env" && cat "$TMP/env" >.env
    elif [ "$have" != "$SHA" ]; then
        TODO="$TODO
.env has another ASTROLAB_BINARY_SHA256, which was kept. For this engine it is:  $line"
    fi
}

install_php() {
    say "== Laravel (PHP)"
    # shellcheck disable=SC2016 # PHP, not shell
    have=$(php -r '$c = json_decode((string) file_get_contents("composer.json"), true); echo $c["require"][$argv[1]] ?? "";' "$PHP_PACKAGE" </dev/null)
    if [ "$have" = "$VERSION" ]; then
        say "$PHP_PACKAGE $VERSION is already required"
    else
        run composer require "$PHP_PACKAGE:$VERSION" --no-interaction || fail "composer require failed."
    fi
    # Publishes config/astrolab.php only if there is none, and keeps an existing astrolab.toml.
    run php artisan astrolab:install --no-interaction || fail "php artisan astrolab:install failed; see above."
    run php artisan astrolab:doctor --no-interaction || PROBLEMS="$PROBLEMS PHP"
    DONE="$DONE
Laravel (PHP): $PHP_PACKAGE $VERSION, config/astrolab.php, the engine. Next: php artisan astrolab:make-report DailyRevenue"
}

install_go() {
    say "== Laravel Go"
    run go get "$GO_MODULE@v$VERSION" || fail "go get failed."
    if grep -rq --include='*.go' --exclude-dir=vendor 'astrolab\.NewPackage(' . 2>/dev/null; then
        if [ -f main.go ]; then
            run go run . astrolab:install || fail "astrolab:install failed; see above."
            run go run . astrolab:doctor || PROBLEMS="$PROBLEMS Go"
        else
            TODO="$TODO
Run your application's astrolab:install and astrolab:doctor commands."
        fi
    else
        TODO="$TODO
Laravel Go lists packages in your code, so add it to bootstrap/app.go yourself:
    import:             astrolab \"$GO_MODULE\"
    in laravel.Options: Packages: []laravel.Package{astrolab.NewPackage()},
then run:  go mod tidy && go run . astrolab:install && go run . astrolab:doctor"
    fi
    DONE="$DONE
Laravel Go: $GO_MODULE v$VERSION and the engine."
}

install_rust() {
    say "== Laravel Rust"
    run cargo add --manifest-path "$RUST_MANIFEST" "$RUST_CRATE@=$VERSION" || fail "cargo add failed."
    if grep -rq --include='*.rs' --exclude-dir=target --exclude-dir=vendor 'AstrolabServiceProvider' . 2>/dev/null; then
        run cargo run --manifest-path "$RUST_MANIFEST" -- astrolab:install || fail "astrolab:install failed; see above."
        run cargo run --manifest-path "$RUST_MANIFEST" -- astrolab:doctor || PROBLEMS="$PROBLEMS Rust"
    else
        TODO="$TODO
Laravel Rust has no package discovery, so add this line yourself, inside
Application::configure().with_providers(|providers| { ... }):
    providers.add(astrolab_laravel::AstrolabServiceProvider::default());
then run:  cargo run -- astrolab:install && cargo run -- astrolab:doctor"
    fi
    DONE="$DONE
Laravel Rust: $RUST_CRATE $VERSION. The engine runs inside your application; there is no binary."
}

main() {
    set -u
    DRY=0
    for arg in "$@"; do
        case $arg in
            --dry-run) DRY=1 ;;
            *) fail "usage: install.sh [--dry-run]" ;;
        esac
    done
    TODO=
    DONE=
    PROBLEMS=

    detect_php
    detect_go
    detect_rust
    [ -n "$PHP$GO$RUST" ] || fail "no Laravel application found in $PWD. Looked for: laravel/framework in the \"require\" of composer.json, go.laravel.com required in go.mod, and laravel-rust among the dependencies in Cargo.toml. Nothing was changed."

    # Everything that can refuse does so before anything changes.
    if [ -n "$PHP" ]; then need composer; fi
    if [ -n "$GO" ]; then need go; fi
    if [ -n "$RUST" ]; then need cargo; fi
    if [ -n "$PHP$GO" ]; then
        [ "$(uname -s)" = Linux ] || fail "the engine runs on Linux only (x86_64 or aarch64), not $(uname -s). Nothing was changed."
        case $(uname -m) in
            x86_64 | amd64) ARCH=x86_64 ;;
            aarch64 | arm64) ARCH=aarch64 ;;
            *) fail "no engine for $(uname -m); only x86_64 and aarch64. Nothing was changed." ;;
        esac
        need curl
        need sha256sum
        need mktemp
        binary_path
        fetch_engine
        place_engine
        record_checksum
    fi
    if [ -n "$PHP" ]; then install_php; fi
    if [ -n "$GO" ]; then install_go; fi
    if [ -n "$RUST" ]; then install_rust; fi

    say ""
    if [ "$DRY" = 1 ]; then
        say "Dry run: nothing was changed."
    else
        say "Installed:$DONE"
    fi
    [ -z "$TODO" ] || say "
Left for you:$TODO"
    [ -z "$PROBLEMS" ] || fail "installed, but astrolab:doctor reported problems (see above):$PROBLEMS"
}

main "$@"
