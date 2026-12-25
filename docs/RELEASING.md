# Releasing

A release is four things, all from one commit on `main` and one version number:

| What | Where it goes | Can it be undone? |
| --- | --- | --- |
| Engine binaries (Linux x86_64 and aarch64), `install.sh`, `LICENSE`, third-party notices, `SHA256SUMS` | GitHub release | A release can be deleted; downloaded copies stay. Never move a published tag. |
| PHP adapter | This repository, read by Packagist through the root `composer.json` | A version can be deleted, but copies and mirrors stay. Never reuse its number. |
| Rust crates `laravel-astrolab-core`, `laravel-astrolab-macros`, `laravel-astrolab` | crates.io | **No.** A version can only be yanked; the name and number are used for good. |
| Go adapter | A tag in this repository, served by the Go module proxy | **No.** The proxy keeps what it has served. |

GitHub Actions is locked for this account, so the steps below build and upload by hand. The
first release was 0.1.0, on 2026-12-24.

## What you need

- Your GitHub account, with push access, and the [GitHub CLI](https://cli.github.com) signed in
  (`gh auth login`), or the web page.
- A Packagist account: sign in with GitHub at <https://packagist.org/login/>.
- A crates.io account: sign in with GitHub at <https://crates.io>, then confirm an email address at
  <https://crates.io/settings/profile>.
- An x86_64 Linux build server with `rustup`, `git`, `curl`, `jq` and `python3`.

Type every token and password at the program's own prompt. Never put one in a file or on a command
line.

## Before the first release

- Read `scripts/release/licenses/polars-parquet-format-0.1.0.txt` (see "Third-party notices").
- In the repository settings, add a rule that limits who can create `v*` and `adapters/go/v*` tags.

## Steps

The examples use `0.1.0`.

### 1. Prepare the commit

**For the engine and PHP alone**, as for 0.3.0, set the number in `engine/Cargo.toml`, `ENGINE_VERSION` in
`core/src/lib.rs`, `Cargo.lock`, the PHP and demo `config/astrolab.php`, `src/Support/EngineConfig.php`, and `VERSION` and
`PHP_VERSION` in `install.sh`; the tests in `engine/tests` name it too. Skip the Go tag and step 7. Do not push the tag by
hand: Packagist shows a tag at once, and the engine has to be there first. Make the draft of step 5 with the tag's name and
the commit as its target; publishing it makes the tag and the files public together.

**For all of them**, set it in `engine/Cargo.toml`. The same number is in `core/Cargo.toml`, `core/src/lib.rs`,
`adapters/laravel-rust/Cargo.toml` (its own version and the two `version = "=…"` of its
dependencies), `adapters/laravel-rust/macros/Cargo.toml`,
`adapters/laravel-php/config/astrolab.php`, `adapters/laravel-php/src/Support/EngineConfig.php`,
`examples/laravel-demo/config/astrolab.php`, `adapters/go/settings.go` and `install.sh`. Then regenerate
`Cargo.lock`, `adapters/laravel-rust/Cargo.lock` and `scripts/cross_adapter/rust/Cargo.lock`.

`php artisan astrolab:update` takes the engine version from the default of `engine.version` in the
new package's `config/astrolab.php` and downloads that release's files. So a package that wants a
new engine must not reach Packagist before that GitHub release is published, and a release's file
names and `SHA256SUMS` format must stay as they are. Add a new config key with its comment above it
and on lines of its own, so that the command can copy it.

Merge to `main` and push. On the build server run `scripts/verify.sh` and the `lint` and
`supply-chain` groups of `scripts/release/gates.sh`. Everything must pass. For the engine and PHP alone that is
`scripts/verify.sh`, `gates.sh php`, `gates.sh lint` and `gates.sh supply-chain php`; for all three, add `--for all` and
leave out the last `php`.

### 2. Build the release files (build server)

```bash
git clone https://github.com/MohamedAbdel-wahed/laravel-astrolab.git && cd laravel-astrolab
git checkout main
bash scripts/release/build-release.sh 0.1.0
```

The files are left in `target/release-files/0.1.0`. The script stops if the tree is not clean or the
version differs from `engine/Cargo.toml`. The aarch64 binary is tested under emulation only, or, if
no emulator can be had, not at all: the last lines of the output say which. Note the commit it
prints. Copy the directory to your own computer.

### 3. Sign (optional, on your own computer)

Without GitHub Actions there is no keyless signature. **`SHA256SUMS` alone proves only that a file
matches the list beside it**: whoever can replace the file on the release page can replace the list
too. It does not show who built the file. A signature with a key that only you hold does show that
you signed that list; it does not show how the files were built.

Once, make the key pair. cosign asks you for a password:

```bash
bash scripts/release/install-tool.sh ~/astrolab-tools cosign
export PATH="$HOME/astrolab-tools/bin:$PATH"
mkdir -m 700 ~/astrolab-key && cd ~/astrolab-key && cosign generate-key-pair
```

Keep `cosign.key` and its password to yourself: never commit or upload it, and keep a backup.
Publish `cosign.pub` by committing it as `docs/cosign.pub`, and add to the release notes that the
list is signed with it. Then, from the repository:

```bash
bash scripts/release/sign-key.sh /path/to/0.1.0 ~/astrolab-key/cosign.key
```

cosign also records the signature in the public Rekor log, after asking. **That record cannot be
removed.** This step was tried with a throwaway key and without the log, never with it.

### 4. Tag (this publishes the Go module)

On your computer, on the commit step 2 printed:

```bash
git tag -a v0.1.0 -m "Astrolab 0.1.0" <commit>
git tag -a adapters/go/v0.1.0 -m "Astrolab for Laravel Go 0.1.0" <commit>
bash scripts/release/check-go-module.sh
git push origin v0.1.0 adapters/go/v0.1.0
```

`check-go-module.sh` must print `OK`; run it with that commit checked out. **Once anyone, or the
proxy, has fetched `adapters/go/v0.1.0`, it cannot be changed or withdrawn.** To make the proxy
fetch it now, from any empty directory:

```bash
GOPROXY=https://proxy.golang.org go list -m github.com/MohamedAbdel-wahed/laravel-astrolab/adapters/go@v0.1.0
```

### 5. GitHub release, as a draft

```bash
gh release create v0.1.0 --draft --verify-tag --title "Astrolab 0.1.0" \
  --notes "Engine binaries for Linux and the installer. See docs/RELEASING.md to check a download." /path/to/0.1.0/*
```

Or upload the same files at <https://github.com/MohamedAbdel-wahed/laravel-astrolab/releases/new> and save it as a draft. It has `install.sh`,
`LICENSE`, `SHA256SUMS`, `THIRD-PARTY-NOTICES.txt` and the two binaries (and
`SHA256SUMS.sigstore.json` if you signed). Leave it a draft until step 8.

### 6. PHP: Packagist

Once, paste <https://github.com/MohamedAbdel-wahed/laravel-astrolab> at <https://packagist.org/packages/submit>, and allow Packagist's GitHub hook when
it asks, so that later tags appear by themselves. The package is
`mohamedabdel-wahed/laravel-astrolab`; its versions are the `vX.Y.Z` tags. Composer downloads only
the PHP package (`.gitattributes`). The root `composer.json` and `adapters/laravel-php/composer.json`
must agree; `scripts/release/test-composer-root.sh` checks it.

A fix to the PHP package alone needs no new engine: tag the commit `vX.Y.Z+1`, set `PHP_VERSION` in
`install.sh`, and make a release `vX.Y.Z+1` with that `install.sh` alone: it is then the newest, and still takes the
engine from the release that has it. 0.3.1 and 0.3.2 are made this way.

### 7. Rust: crates.io

Once, make a token at <https://crates.io/settings/tokens> with the scopes `publish-new` and
`publish-update`. On a machine with Rust, in a clean checkout of the tag:

```bash
cargo login                       # paste the token at the prompt
cargo publish -p laravel-astrolab-core
cd adapters/laravel-rust
cargo publish -p laravel-astrolab-macros
cargo publish -p laravel-astrolab
cargo logout
```

In this order: the adapter needs the other two to be on crates.io. **None of this can be undone.**
The three names were free on 2026-12-23; try `cargo publish --dry-run -p laravel-astrolab-core` first.

### 8. Publish the release, last

`install.sh` is served from the **latest published release** and fetches the packages, so publish
only when steps 4, 6 and 7 are done: press **Publish release** on the draft. Check one download as
below, and run the installer once in a new application:

```bash
curl -fsSL https://github.com/MohamedAbdel-wahed/laravel-astrolab/releases/latest/download/install.sh | sh
```

Then remove the "not published yet" notes in `README.md`, `adapters/laravel-php/README.md` and
`adapters/laravel-rust/README.md`.

## When GitHub Actions works

Push a tag `vX.Y.Z`, then start `.github/workflows/release.yml` on that tag by hand. It builds, smoke-tests both
binaries on their own architecture, signs without a key, attests provenance and creates a **draft**
release with each file and its `.sigstore.json`. It replaces steps 2, 3 and 5; publish that draft
in step 8. It stops unless the
tag equals the version in `engine/Cargo.toml` and the commit is on `main`. Attestations need the
repository to stay public. **Not yet run:** neither workflow has run on GitHub.

## Third-party notices

`scripts/release/notices.sh <file>` writes `THIRD-PARTY-NOTICES.txt`: the crates of the musl engine
(normal and build dependencies, both architectures) with their licence files, the C code among
them, musl, libunwind and Zig's runtime support, the Rust standard library and the time zone data.
It runs in the CI supply-chain job too, and fails when a crate has no licence text, declares a
licence `deny.toml` does not allow, or compiles native code that `notices.py` does not list.

Two crates publish no licence file, so their text is committed in `scripts/release/licenses/`, one
file for each exact version. `polars-parquet-format` has none upstream either: its file holds the
standard texts of the licences its manifest declares, which is worth a look before the first
release. After an upgrade, check upstream again before renaming a file to the new version.

## Verifying a download

Set the version and architecture you downloaded, and check the file against the list:

```bash
V=0.1.0
FILE=astrolab-$V-linux-x86_64
sha256sum --check --ignore-missing SHA256SUMS
```

`OK` means only that the file matches that list. It does not show who made either.

**If the release has `SHA256SUMS.sigstore.json` alone** (built by hand), check the list with the
project's public key, `docs/cosign.pub`, taken from the repository and not from the release page,
using [cosign](https://github.com/sigstore/cosign) 3.x:

```bash
cosign verify-blob --key cosign.pub --bundle SHA256SUMS.sigstore.json SHA256SUMS
```

`Verified OK` means the holder of the key signed this list.

**If each file has its own `.sigstore.json`** (built by `release.yml`), check the binary itself:

```bash
cosign verify-blob \
  --bundle "$FILE.sigstore.json" \
  --certificate-identity "https://github.com/MohamedAbdel-wahed/laravel-astrolab/.github/workflows/release.yml@refs/tags/v$V" \
  --certificate-oidc-issuer https://token.actions.githubusercontent.com \
  "$FILE"
gh attestation verify "$FILE" --repo MohamedAbdel-wahed/laravel-astrolab \
  --signer-workflow MohamedAbdel-wahed/laravel-astrolab/.github/workflows/release.yml
```

This shows that this repository's release workflow, run for that tag, produced the file. Keep the
identity exact: a pattern that matches any workflow or tag proves much less.

The binary is statically linked against musl, so it does not depend on the distribution's C
library. Install it where `engine.binary` points and set `engine.sha256` to its line in
`SHA256SUMS`.

## Changing the pinned tools

Actions are pinned by commit, with the version in a comment. Downloaded tools are listed with their
checksums in `scripts/release/tools.txt`; the Python tools that `verify.sh` uses are in
`scripts/release/python-tools.txt`, regenerated with:

```bash
cd scripts/release
uv pip compile --generate-hashes --universal --python-version 3.12 python-tools.in -o python-tools.txt
```
