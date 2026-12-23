"""Writes THIRD-PARTY-NOTICES.txt for the musl engine binary. Called by notices.sh.

Fails, writing nothing, when a linked crate has no licence text, declares a licence deny.toml does
not allow, or builds native code that is not listed in NATIVE below.
"""

import argparse
import html.parser
import json
import os
import re
import sys
import tomllib

# Crates that compile or link native code, each looked at by hand. The value lists the licence files
# of code that is not the crate's own and has to be there.
NATIVE = {
    "blake3": [],
    "lz4-sys": ["liblz4/lib/LICENSE"],
    "psm": [],
    "rayon-core": [],  # `links` only keeps one copy in the tree
    "signal-hook": [],
    "stacker": [],
    "zstd-sys": ["zstd/LICENSE"],
}
# Licence files, by path prefix inside the crate, that do not apply to what is in the binary. zstd is
# offered under BSD or GPLv2 and the BSD text is taken; of lz4 only liblz4/lib is compiled.
NOT_TAKEN = {
    "lz4-sys": ("liblz4/contrib/", "liblz4/examples/", "liblz4/programs/", "liblz4/tests/"),
    "zstd-sys": ("zstd/COPYING",),
}
GPL = re.compile(r"GNU (LESSER |AFFERO )?GENERAL PUBLIC LICENSE\s+Version")
LICENCE_FILE = re.compile(r"(?i)^(un)?(licen[sc]e|copying|copyright|notice)([-_.].*)?$")
SOURCE_FILE = re.compile(r"(?i)\.(rs|c|h|cc|cpp|py|sh|toml|json)$")


def allowed(expression, allow):
    """Whether an SPDX expression can be satisfied with the licences in `allow`."""
    tokens = re.findall(r"\(|\)|[^\s()]+", expression.replace("/", " OR "))

    def either():
        value = both()
        while tokens and tokens[0] == "OR":
            tokens.pop(0)
            value = both() or value
        return value

    def both():
        value = one()
        while tokens and tokens[0] == "AND":
            tokens.pop(0)
            value = one() and value
        return value

    def one():
        if not tokens:
            return False
        token = tokens.pop(0)
        if token == "(":
            value = either()
            if not tokens or tokens.pop(0) != ")":
                return False
            return value
        if tokens and tokens[0] == "WITH":
            tokens.pop(0)
            token = f"{token} WITH {tokens.pop(0) if tokens else ''}"
        return token in allow

    return either() and not tokens


class Text(html.parser.HTMLParser):
    """The text of an HTML page, without tags."""

    def __init__(self):
        super().__init__()
        self.parts = []
        self.skip = False

    def handle_starttag(self, tag, attrs):
        self.skip = self.skip or tag in ("style", "script")

    def handle_endtag(self, tag):
        if tag in ("style", "script"):
            self.skip = False

    def handle_data(self, data):
        if not self.skip:
            self.parts.append(data)


def read(path):
    with open(path, encoding="utf-8", errors="replace") as file:
        return file.read().replace("\r\n", "\n").strip()


def licence_files(name, directory):
    """Every licence file in a crate, as paths relative to it."""
    found = []
    for folder, _, files in os.walk(directory):
        for file in files:
            relative = os.path.relpath(os.path.join(folder, file), directory)
            if LICENCE_FILE.match(file) and not SOURCE_FILE.search(file) and not relative.startswith(NOT_TAKEN.get(name, ())):
                found.append(relative)
    return sorted(found)


def main():
    parser = argparse.ArgumentParser()
    for name in ("metadata", "tree", "deny", "extra", "zig", "rust-doc", "out"):
        parser.add_argument(f"--{name}", required=True)
    args = parser.parse_args()

    with open(args.metadata, encoding="utf-8") as file:
        metadata = json.load(file)
    packages = {(p["name"], p["version"]): p for p in metadata["packages"]}
    with open(args.deny, "rb") as file:
        allow = set(tomllib.load(file)["licenses"]["allow"])
    with open(args.tree, encoding="utf-8") as file:
        linked = sorted({(n, v.removeprefix("v")) for n, v in (line.split()[:2] for line in file if line.strip())})

    problems, crates, texts, tzdata = [], [], {}, None
    for name, version in linked:
        package = packages.get((name, version))
        label = f"{name} {version}"
        if package is None:
            problems.append(f"{label}: not in cargo metadata")
            continue
        if package["id"] in metadata["workspace_members"]:
            continue
        licence = package.get("license") or ""
        if not allowed(licence, allow):
            problems.append(f"{label}: licence not allowed by deny.toml: '{licence}'")
        native = package.get("links") or any(
            d["kind"] == "build" and d["name"] in ("cc", "cmake", "pkg-config") for d in package["dependencies"]
        )
        if native and name not in NATIVE:
            problems.append(f"{label}: native code; look at its licences and add it to NATIVE")
        directory = os.path.dirname(package["manifest_path"])
        files = licence_files(name, directory)
        for needed in NATIVE.get(name, []):
            if needed not in files:
                problems.append(f"{label}: {needed} is missing")
        found = [read(os.path.join(directory, file)) for file in files]
        for file, text in zip(files, found):
            if GPL.search(text):
                problems.append(f"{label}: {file} is the GPL; decide whether it applies and add it to NOT_TAKEN")
        if name == "chrono-tz":
            # The release of the database the crate was made from, as its own NEWS file says.
            news = os.path.join(directory, "tz/NEWS")
            release = re.search(r"(?m)^Release (\d{4}[a-z]+)", read(news)) if os.path.isfile(news) else None
            tzdata = release.group(1) if release else None
            if tzdata is None:
                problems.append(f"{label}: cannot tell the time zone database release from tz/NEWS")
        committed = os.path.join(args.extra, f"{name}-{version}.txt")
        if os.path.isfile(committed):
            found.append(read(committed))
        if not any(found):
            problems.append(f"{label}: no licence text; add one as {os.path.basename(committed)}")
        crates.append(f"{label}  ({licence})")
        for text in found:
            if text:
                texts.setdefault(text, []).append(label)

    if problems:
        sys.exit("notices:\n  " + "\n  ".join(problems))

    sections = []

    def section(title, body):
        sections.append(f"{'=' * 100}\n{title}\n{'=' * 100}\n\n{body}\n")

    section(
        "Third-party software in the Astrolab engine binary",
        "The binary contains, or was built with, the software listed here. Each part stays under its\n"
        "own licence, reproduced below.",
    )
    section("Rust crates (including what their build scripts use)", "\n".join(crates))
    for text, users in sorted(texts.items(), key=lambda item: item[1]):
        section("Applies to: " + ", ".join(dict.fromkeys(users)), text)
    section("musl C library", read(os.path.join(args.zig, "lib/libc/musl/COPYRIGHT")))
    section("LLVM libunwind, as shipped with Zig", read(os.path.join(args.zig, "lib/libunwind/LICENSE.TXT")))
    section("Zig runtime support (compiler-rt)", read(os.path.join(args.zig, "LICENSE")))
    if tzdata:
        section(
            "Time zone data",
            f"IANA Time Zone Database {tzdata}, compiled into the binary by chrono-tz. The database is in\n"
            "the public domain; its own notice is among the texts above.",
        )
    page = Text()
    page.feed(read(os.path.join(args.rust_doc, "COPYRIGHT-library.html")))
    library = re.sub(r"\n\s*\n+", "\n\n", "".join(page.parts)).strip()
    section("Rust standard library", library)
    for licence in sorted(os.listdir(os.path.join(args.rust_doc, "licenses"))):
        if licence.removesuffix(".txt") in ("Apache-2.0", "BSD-2-Clause", "LLVM-exception", "MIT", "Unicode-3.0"):
            section(f"Rust standard library: {licence.removesuffix('.txt')}", read(os.path.join(args.rust_doc, "licenses", licence)))

    with open(args.out, "w", encoding="utf-8") as file:
        file.write("\n".join(sections))
    print(f"notices: {len(crates)} crates, {len(texts)} distinct texts")


if __name__ == "__main__":
    main()
