#!/bin/sh
# Installs Astrolab in the Laravel application of the current directory:
#
#   curl -fsSL https://github.com/MohamedAbdel-wahed/laravel-astrolab/releases/latest/download/install.sh | sh
#
# It finds out whether the application is Laravel (PHP), Laravel Rust or Laravel Go, shows what it
# will do, asks once, and does it: the newest package, the engine binary for PHP
# and Go, the registration line for Rust and Go, and the adapter's own install and doctor commands.
# It never uses sudo and writes only inside the project (your package manager keeps its own caches).
# It edits code only where it recognises the standard skeleton, checks that the project still builds,
# and puts the files back if it does not.
#
#   --yes       do not ask (needed where there is no terminal, such as CI)
#   --dry-run   show what would be done and stop
#
# Everything is inside functions and main is called on the last line, so a cut download runs nothing.

VERSION=0.3.0
# The PHP package can have a newer patch release than the engine.
PHP_VERSION=0.3.2
# The newest Laravel Rust and Laravel Go packages, and the engine that the Go one expects.
RUST_GO_VERSION=0.1.0
RELEASES=https://github.com/MohamedAbdel-wahed/laravel-astrolab/releases/download
PHP_PACKAGE=mohamedabdel-wahed/laravel-astrolab
GO_MODULE=github.com/MohamedAbdel-wahed/laravel-astrolab/adapters/go
RUST_CRATE=laravel-astrolab

RUST_PROVIDER='providers.add(astrolab_laravel::AstrolabServiceProvider::default());'
GO_PACKAGE='astrolab.NewPackage()'

say() { printf '%s\n' "$*"; }
fail() {
    printf '%sastrolab:%s %s\n' "$RED" "$PLAIN" "$*" >&2
    exit 1
}
need() {
    command -v "$1" >/dev/null 2>&1 || fail "$1 is needed and was not found. Install it and run this again; nothing was changed."
}
tick() { say "  $GREEN$TICK$PLAIN $*"; }
cross() { say "  $RED$CROSS$PLAIN $*"; }

# step <what> <command...>: runs it quietly; its output is shown only if it fails, and its
# warnings (a WARN line and what it wraps onto) if it succeeds.
step() {
    what=$1
    shift
    if "$@" </dev/null >"$WORK/log" 2>&1; then
        tick "$what"
        [ -n "${QUIET-}" ] || awk '/^[[:space:]]*$/ { warn = 0 } /^[[:space:]]*WARN[[:space:]]/ { warn = 1 } warn' "$WORK/log" | sed 's/^/  /'
        return 0
    fi
    cross "$what"
    say "    this failed:  $*"
    tail -n 25 "$WORK/log" | sed 's/^/    /'
    return 1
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
    [ "$count" = 1 ] || fail "this Cargo workspace has $count packages that use laravel-rust:$members. Run the installer where one package is, or: cargo add -p <name> $RUST_CRATE@=$RUST_GO_VERSION. Nothing was changed."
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

# storage/astrolab is not ignored by a fresh application's git, so the engine and the data there
# could be committed. Written here too, in case the installer stops before the adapter's install.
keep_out_of_git() {
    case $BINARY in
        storage/astrolab/* | ./storage/astrolab/* | "$PWD"/storage/astrolab/*) ;;
        *) return 0 ;;
    esac
    file=storage/astrolab/.gitignore
    [ -e "$file" ] || [ -L "$file" ] || printf '*\n!.gitignore\n' >"$file" || fail "could not write $file"
}

# Downloads the engine next to its place and checks it. Nothing is made executable before the
# checksum matches.
fetch_engine() {
    name=astrolab-$VERSION-linux-$ARCH
    dir=$(dirname "$BINARY")
    (umask 022 && mkdir -p "$dir") || fail "could not create $dir"
    keep_out_of_git
    TMP=$(mktemp -d "$dir/.download.XXXXXX") || fail "could not create a temporary directory in $dir"
    for file in "$name" SHA256SUMS; do
        curl -fsSL --retry 2 -o "$TMP/$file" "$RELEASES/v$VERSION/$file" </dev/null || fail "could not download $RELEASES/v$VERSION/$file"
    done
    want=$(awk -v name="$name" '$2 == name || $2 == "*" name { print $1 }' "$TMP/SHA256SUMS")
    got=$(sha_of "$TMP/$name")
    [ "${#want}" = 64 ] && [ "$want" = "$got" ] ||
        fail "the downloaded engine does not match SHA256SUMS; it was deleted and nothing was installed."
    SHA=$got
}

place_engine() {
    OLD_SHA=
    [ ! -f "$BINARY" ] || OLD_SHA=$(sha_of "$BINARY")
    downloaded=$TMP/astrolab-$VERSION-linux-$ARCH
    chmod 0755 "$downloaded" || fail "could not make the engine executable"
    mv -f "$downloaded" "$BINARY" || fail "could not put the engine at $BINARY"
    tick "engine $VERSION at $BINARY, SHA-256 checked"
}

# Records the checksum in .env. A value this installer did not put there is left alone.
record_checksum() {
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

count() { grep -c -- "$1" "$2"; }

# The registration in the standard Laravel Go skeleton's bootstrap/app.go, printed to stdout.
go_edited() {
    awk -v module="$GO_MODULE" -v new="$GO_PACKAGE" -v has="$(count 'Packages:' bootstrap/app.go)" '
        $0 == "\tlaravel \"go.laravel.com\"" { print "\tastrolab \"" module "\"" }
        /^\t\tPackages: +\[\]laravel\.Package[{]/ {
            if (/[{]$/) { print; print "\t\t\t" new ","; next }
            if (/[{][}]/) sub(/[{][}]/, "{" new "}"); else sub(/laravel\.Package[{]/, "&" new ", ")
            print; next
        }
        { print }
        $0 == "\treturn laravel.Options{" && has == 0 { print "\t\tPackages: []laravel.Package{" new "}," }
    ' bootstrap/app.go
}

# already: registered. edit: the standard place is there. manual: it is not.
plan_go() {
    GO_EDIT=manual
    if grep -rqF --include='*.go' --exclude-dir=vendor "\"$GO_MODULE\"" . 2>/dev/null; then
        GO_EDIT=already
        return 0
    fi
    f=bootstrap/app.go
    [ -f "$f" ] || return 0
    tab=$(printf '\t')
    [ "$(count "^${tab}return laravel\\.Options{\$" "$f")" = 1 ] || return 0
    [ "$(count "^${tab}laravel \"go\\.laravel\\.com\"\$" "$f")" = 1 ] || return 0
    case $(count 'Packages:' "$f") in
        0) ;;
        1) grep -q "^${tab}${tab}Packages: *\\[\\]laravel\\.Package{" "$f" || return 0 ;;
        *) return 0 ;;
    esac
    GO_EDIT=edit
}

# The registration in the standard Laravel Rust skeleton's src/app.rs, printed to stdout.
rust_edited() {
    awk -v add="$RUST_PROVIDER" -v has="$(count with_providers "$RUST_APP")" '
        { print }
        has > 0 && $0 == "        .with_providers(|providers| {" { print "            " add }
        has == 0 && $0 == "    Application::configure()" {
            print "        .with_providers(|providers| {"
            print "            " add
            print "        })"
        }
    ' "$RUST_APP"
}

plan_rust() {
    RUST_EDIT=manual
    RUST_DIR=$(dirname "$RUST_MANIFEST")
    if grep -rq --include='*.rs' --exclude-dir=target --exclude-dir=vendor 'AstrolabServiceProvider' "$RUST_DIR" 2>/dev/null; then
        RUST_EDIT=already
        return 0
    fi
    RUST_APP=${RUST_DIR#./}/src/app.rs
    [ "$RUST_DIR" != . ] || RUST_APP=src/app.rs
    [ -f "$RUST_APP" ] || return 0
    case $(count with_providers "$RUST_APP") in
        0)
            [ "$(count 'Application::configure' "$RUST_APP")" = 1 ] || return 0
            [ "$(count '^    Application::configure()$' "$RUST_APP")" = 1 ] || return 0
            ;;
        1) [ "$(count '^        \.with_providers(|providers| {$' "$RUST_APP")" = 1 ] || return 0 ;;
        *) return 0 ;;
    esac
    RUST_EDIT=edit
}

# show_diff <file> <command that prints its new content>
show_diff() {
    if command -v diff >/dev/null 2>&1; then
        "$2" | diff -U1 "$1" - | sed -e 1,2d -e "s/^+.*/$GREEN&$PLAIN/" -e 's/^/      /'
    else
        "$2" | sed 's/^/      /'
    fi
}

go_manual() {
    say "      import:              astrolab \"$GO_MODULE\""
    say "      in laravel.Options:  Packages: []laravel.Package{$GO_PACKAGE},"
    say "      then:                go mod tidy && go run . astrolab:install && go run . astrolab:doctor"
}
rust_manual() {
    say "      inside Application::configure().with_providers(|providers| { ... }):"
    say "          $RUST_PROVIDER"
    say "      then:  cargo run -- astrolab:install && cargo run -- astrolab:doctor"
}

# What will happen. Nothing has been changed yet.
summary() {
    say ""
    say "  ${BOLD}Astrolab $VERSION$PLAIN"
    say ""
    if [ -n "$PHP" ]; then
        say "  Found Laravel (PHP). This will:"
        say "    add $PHP_PACKAGE $PHP_VERSION   (composer.json, composer.lock)"
        say "    create config/astrolab.php if there is none, and storage/astrolab/"
        say "    create app/Providers/AstrolabServiceProvider.php   (who may open the dashboard at /astrolab)"
    fi
    if [ -n "$GO" ]; then
        say "  Found Laravel Go. This will:"
        say "    add $GO_MODULE v$RUST_GO_VERSION   (go.mod, go.sum)"
        case $GO_EDIT in
            edit)
                say "    register the package in bootstrap/app.go:"
                show_diff bootstrap/app.go go_edited
                ;;
            already) say "    leave your code as it is: the package is already registered" ;;
            manual)
                say "    not edit your code: the standard registration place was not found. You will add:"
                go_manual
                ;;
        esac
    fi
    if [ -n "$RUST" ]; then
        say "  Found Laravel Rust. This will:"
        say "    add $RUST_CRATE $RUST_GO_VERSION   ($RUST_MANIFEST, Cargo.lock)"
        case $RUST_EDIT in
            edit)
                say "    register the provider in $RUST_APP:"
                show_diff "$RUST_APP" rust_edited
                ;;
            already) say "    leave your code as it is: the provider is already registered" ;;
            manual)
                say "    not edit your code: the standard registration place was not found. You will add:"
                rust_manual
                ;;
        esac
    fi
    if [ -n "$PHP$GO" ]; then
        say "  and put the engine at $BINARY, with its checksum in .env."
    fi
    say "  storage/astrolab, where Astrolab keeps its data by default, gets a .gitignore"
    say "  so that nothing in it is committed."
    say ""
}

# Asks once. The script itself arrives on standard input, so the answer comes from the terminal.
approve() {
    [ "$YES" = 0 ] || return 0
    (: </dev/tty >/dev/tty) 2>/dev/null ||
        fail "there is no terminal to ask on. Run it again with --yes (curl ... | sh -s -- --yes). Nothing was changed."
    printf '  Install Astrolab? [Y/n] ' >/dev/tty
    IFS= read -r answer </dev/tty || answer=n
    case $answer in
        "" | y | Y | yes | Yes | YES) ;;
        *)
            say "  Nothing was changed."
            exit 1
            ;;
    esac
}

# keep <file...>: copies of what a code edit and its check touch, to put back exactly.
keep() {
    KEPT="$*"
    i=0
    for file in $KEPT; do
        i=$((i + 1))
        rm -f "$WORK/kept$i"
        [ ! -f "$file" ] || cp -p "$file" "$WORK/kept$i" || fail "could not copy $file; nothing was edited."
    done
}
put_back() {
    i=0
    for file in $KEPT; do
        i=$((i + 1))
        if [ -f "$WORK/kept$i" ]; then cat "$WORK/kept$i" >"$file"; else rm -f "$file"; fi
    done
    say "    put back as they were: $KEPT"
    KEPT=
}
cleanup() {
    # Stopped between an edit and its check: the files go back.
    [ -z "$KEPT" ] || put_back
    [ -z "$TMP" ] || rm -rf "$TMP"
    [ -z "$WORK" ] || rm -rf "$WORK"
}

# edit <file> <command that prints its new content>
edit() {
    "$2" >"$WORK/new" && cat "$WORK/new" >"$1" && tick "edited $1"
}

# Outside APP_ENV=local the dashboard opens with a password: it shows the logs.
ask_password() {
    [ -f .env ] && [ "$(env_value APP_ENV)" != local ] && [ -z "$(env_value ASTROLAB_PASSWORD)" ] || return 0
    if [ "$YES" = 0 ]; then
        say ""
        say "  Choose the password that opens Astrolab on this site."
        for _ in 1 2 3; do
            if php artisan astrolab:password </dev/tty >/dev/tty 2>&1; then return 0; fi
        done
    fi
    TODO="$TODO
    Choose the password that opens Astrolab:  php artisan astrolab:password"
}

# nginx's errors on the log pages: the command finds the log and asks.
ask_nginx() {
    [ "$YES" = 0 ] && [ -f .env ] && [ -d /etc/nginx ] && [ -z "$(env_value ASTROLAB_NGINX_LOG)" ] || return 0
    php artisan astrolab:nginx --if-found </dev/tty >/dev/tty 2>&1 || true
}

install_php() {
    # shellcheck disable=SC2016 # PHP, not shell
    have=$(php -r '$c = json_decode((string) file_get_contents("composer.json"), true); echo $c["require"][$argv[1]] ?? "";' "$PHP_PACKAGE" </dev/null)
    if [ "$have" = "$PHP_VERSION" ]; then
        tick "$PHP_PACKAGE $PHP_VERSION is already required"
    else
        step "composer require $PHP_PACKAGE $PHP_VERSION" composer require "$PHP_PACKAGE:$PHP_VERSION" --no-interaction || exit 1
    fi
    # Publishes config/astrolab.php only if there is none, and keeps an existing astrolab.toml.
    step "php artisan astrolab:install" php artisan astrolab:install --no-interaction || exit 1
    # What can wait is shown on the dashboard's own Health page, in plain words.
    QUIET=1
    step "php artisan astrolab:doctor" php artisan astrolab:doctor --no-interaction || PROBLEMS="$PROBLEMS php artisan astrolab:doctor;"
    QUIET=
    ask_password
    ask_nginx
    path=$(env_value ASTROLAB_DASHBOARD_PATH)
    OPEN="Open /${path:-astrolab} on your site."
}

install_go() {
    step "go get the Astrolab module v$RUST_GO_VERSION" go get "$GO_MODULE@v$RUST_GO_VERSION" || exit 1
    if [ "$GO_EDIT" = edit ]; then
        keep bootstrap/app.go go.mod go.sum
        # A file that was gofmt-formatted stays so; another is not reformatted.
        formatted=0
        if command -v gofmt >/dev/null 2>&1 && [ -z "$(gofmt -l bootstrap/app.go </dev/null 2>&1)" ]; then formatted=1; fi
        if edit bootstrap/app.go go_edited &&
            { [ "$formatted" = 0 ] || gofmt -w bootstrap/app.go </dev/null; } &&
            step "go mod tidy" go mod tidy && step "the project still builds (go build ./...)" go build ./...; then
            KEPT=
            GO_EDIT=already
        else
            put_back
            GO_EDIT=failed
        fi
    fi
    if [ "$GO_EDIT" != already ]; then
        TODO="$TODO
    Register the Go package yourself:
$(go_manual)"
        [ "$GO_EDIT" != failed ] || PROBLEMS="$PROBLEMS the edit of bootstrap/app.go (undone);"
        return 0
    fi
    if ! step "astrolab:install" go run . astrolab:install; then
        PROBLEMS="$PROBLEMS go run . astrolab:install;"
        return 0
    fi
    step "astrolab:doctor" go run . astrolab:doctor || PROBLEMS="$PROBLEMS go run . astrolab:doctor;"
    NEXT="$NEXT
    go run . astrolab:make-report DailyRevenue"
}

install_rust() {
    step "cargo add $RUST_CRATE $RUST_GO_VERSION" cargo add --manifest-path "$RUST_MANIFEST" "$RUST_CRATE@=$RUST_GO_VERSION" || exit 1
    if [ "$RUST_EDIT" = edit ]; then
        keep "$RUST_APP" Cargo.lock
        say "  checking that the project still builds; the first build takes a while"
        if edit "$RUST_APP" rust_edited &&
            step "the project still builds (cargo check)" cargo check --manifest-path "$RUST_MANIFEST"; then
            KEPT=
            RUST_EDIT=already
        else
            put_back
            RUST_EDIT=failed
        fi
    fi
    if [ "$RUST_EDIT" != already ]; then
        TODO="$TODO
    Register the provider yourself:
$(rust_manual)"
        [ "$RUST_EDIT" != failed ] || PROBLEMS="$PROBLEMS the edit of $RUST_APP (undone);"
        return 0
    fi
    if ! step "astrolab:install" cargo run --manifest-path "$RUST_MANIFEST" -- astrolab:install; then
        PROBLEMS="$PROBLEMS cargo run -- astrolab:install;"
        return 0
    fi
    step "astrolab:doctor" cargo run --manifest-path "$RUST_MANIFEST" -- astrolab:doctor || PROBLEMS="$PROBLEMS cargo run -- astrolab:doctor;"
    NEXT="$NEXT
    cargo run -- astrolab:make-report DailyRevenue"
}

main() {
    set -u
    DRY=0
    YES=0
    RED='' GREEN='' BOLD='' PLAIN=''
    if [ -t 1 ] && [ -z "${NO_COLOR-}" ]; then
        RED=$(printf '\033[31m') GREEN=$(printf '\033[32m') BOLD=$(printf '\033[1m') PLAIN=$(printf '\033[0m')
    fi
    TICK=$(printf '\342\234\223') CROSS=$(printf '\342\234\227')
    for arg in "$@"; do
        case $arg in
            --dry-run) DRY=1 ;;
            --yes | -y) YES=1 ;;
            *) fail "usage: install.sh [--yes] [--dry-run]" ;;
        esac
    done
    TODO=''
    NEXT=''
    PROBLEMS=''
    KEPT=''
    TMP=''
    WORK=''
    BINARY=''

    detect_php
    detect_go
    detect_rust
    [ -n "$PHP$GO$RUST" ] || fail "no Laravel application found in $PWD. Looked for: laravel/framework in the \"require\" of composer.json, go.laravel.com required in go.mod, and laravel-rust among the dependencies in Cargo.toml. Nothing was changed."

    [ -n "$PHP" ] || VERSION=$RUST_GO_VERSION

    # Everything that can refuse does so before anything changes.
    if [ -n "$PHP" ]; then need composer; fi
    if [ -n "$GO" ]; then
        need go
        plan_go
    fi
    if [ -n "$RUST" ]; then
        need cargo
        plan_rust
    fi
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
    fi

    summary
    if [ "$DRY" = 1 ]; then
        say "  Dry run: nothing was changed."
        exit 0
    fi
    approve

    OPEN=
    trap cleanup EXIT
    trap 'exit 1' HUP INT TERM
    WORK=$(mktemp -d "$PWD/.astrolab-install.XXXXXX") || fail "could not create a temporary directory in the project"
    if [ -n "$PHP$GO" ]; then
        fetch_engine
        place_engine
        record_checksum
    fi
    if [ -n "$PHP" ]; then install_php; fi
    if [ -n "$GO" ]; then install_go; fi
    if [ -n "$RUST" ]; then install_rust; fi

    say ""
    [ -z "$TODO" ] || say "  Left for you:$TODO
"
    [ -z "$PROBLEMS" ] || fail "installed, but not everything works yet. Look at and run again:$PROBLEMS"
    say "  ${BOLD}Astrolab is installed.$PLAIN"
    [ -z "$OPEN" ] || say "  $OPEN"
    [ -z "$NEXT" ] || say "  Next, make your first report:$NEXT"
}

main "$@"
