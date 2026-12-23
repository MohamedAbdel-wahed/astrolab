# Releasing the engine

A release is the engine binary for Linux x86_64 and aarch64, with the project's MIT `LICENSE` and the
notices of the third-party code inside the binary. Pushing a tag `vX.Y.Z` runs
`.github/workflows/release.yml`, which ends in a **draft** GitHub release. Nothing is public until
a person publishes the draft.

**Not yet run:** neither workflow has run on GitHub. The build, smoke and packaging scripts have
run on a Linux server; signing, provenance and the draft release have not run anywhere.

## Before the first release

- Read `scripts/release/licenses/polars-parquet-format-0.1.0.txt` (see "Third-party notices").
- Keep the repository public, as it is now. GitHub offers artifact attestations for private
  repositories only on Enterprise Cloud, so the `sign` job would fail there. Keyless signing also
  writes the repository and workflow name to the public Rekor log.
- In the repository settings, add a rule that limits who can create `v*` tags. A tag runs the
  workflow as it is in the tagged commit.

## Steps

1. Set the new version in `engine/Cargo.toml`. The same number is the default `engine.version` in
   `core/src/config.rs`, `adapters/laravel-php/config/astrolab.php`,
   `adapters/laravel-php/src/Support/EngineConfig.php`,
   `examples/laravel-demo/config/astrolab.php` and `adapters/go/settings.go`; change them with it.
2. Regenerate the three lock files that record that version (`Cargo.lock`,
   `adapters/laravel-rust/Cargo.lock` and `scripts/cross_adapter/rust/Cargo.lock`), merge to
   `main`, and run `scripts/verify.sh` and the `lint` and
   `supply-chain` groups of `scripts/release/gates.sh` on a build server. GitHub does not run them
   on a push; `ci.yml` can be started by hand.
3. Tag that commit and push the tag:

   ```bash
   git tag -a v0.1.0 -m "Astrolab 0.1.0"
   git push origin v0.1.0
   ```

4. The workflow stops unless the tag equals the version in `engine/Cargo.toml` and the commit is on
   `main`. It then runs the CI gates, builds, smoke-tests both binaries on their own architecture,
   writes `SHA256SUMS`, signs, attests and creates the draft.
5. Open the draft release, check that it has these ten files, verify one download as below, and
   publish it:

   ```
   astrolab-X.Y.Z-linux-x86_64     astrolab-X.Y.Z-linux-x86_64.sigstore.json
   astrolab-X.Y.Z-linux-aarch64    astrolab-X.Y.Z-linux-aarch64.sigstore.json
   LICENSE                         LICENSE.sigstore.json
   THIRD-PARTY-NOTICES.txt         THIRD-PARTY-NOTICES.txt.sigstore.json
   SHA256SUMS                      SHA256SUMS.sigstore.json
   ```

If a run fails after the draft was created, delete the draft before running it again. Never move a
published tag; release a new version.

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

You need the binary, `SHA256SUMS`, the matching `.sigstore.json` file and
[cosign](https://github.com/sigstore/cosign) (3.x). Set the version and architecture you
downloaded:

```bash
V=0.1.0
FILE=astrolab-$V-linux-x86_64

sha256sum --check --ignore-missing SHA256SUMS

cosign verify-blob \
  --bundle "$FILE.sigstore.json" \
  --certificate-identity "https://github.com/MohamedAbdel-wahed/astrolab/.github/workflows/release.yml@refs/tags/v$V" \
  --certificate-oidc-issuer https://token.actions.githubusercontent.com \
  "$FILE"
```

Both must succeed (`OK` and `Verified OK`) before you make the file executable. The checksum alone
only shows that the file arrived whole; the signature shows that this repository's release
workflow, run for that tag, produced it. Keep the identity exact: a pattern that matches any
workflow or any tag proves much less.

The build provenance can be checked as well, with the GitHub CLI:

```bash
gh attestation verify "$FILE" --repo MohamedAbdel-wahed/astrolab \
  --signer-workflow MohamedAbdel-wahed/astrolab/.github/workflows/release.yml
```

The binary is statically linked against musl, so it does not depend on the distribution's C
library. Install it where `engine.binary` points and set `engine.sha256` to its line in
`SHA256SUMS`.

## Still the owner's choice

| Choice | State today | What it involves |
| --- | --- | --- |
| Packagist | Not published. | Packagist reads `composer.json` from a repository's root, so `adapters/laravel-php` needs a repository of its own, filled by a subtree split. |
| crates.io | Not published; every crate has `publish = false`. | Publishing `core` before the Laravel Rust adapter, versions on the path dependencies, and checking that the names are free. Publication cannot be undone. |
| Go proxy | Not published. | The module lives in a subdirectory, so its tags are `adapters/go/vX.Y.Z`. The repository is public, so the proxy serves a pushed tag and keeps it for good. |

## Changing the pinned tools

Actions are pinned by commit, with the version in a comment. Downloaded tools are listed with their
checksums in `scripts/release/tools.txt`; the Python tools that `verify.sh` uses are in
`scripts/release/python-tools.txt`, regenerated with:

```bash
cd scripts/release
uv pip compile --generate-hashes --universal --python-version 3.12 python-tools.in -o python-tools.txt
```
