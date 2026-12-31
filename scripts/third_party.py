#!/usr/bin/env python3
"""Writes THIRD-PARTY-NOTICES.txt: what the toskr binary is built from.

    python3 scripts/third_party.py            write the file
    python3 scripts/third_party.py --check    fail if it is not up to date

It lists every crate compiled into the binary for Linux on x86_64, with its
licence, its source and the licence texts it ships. It reads what cargo has
already downloaded and adds what cargo cannot know: SQLite, Rust's own
library and the engine vendored for the browser. It refuses a licence that is
not on the list below, so a new one is looked at by a person first.
"""

import hashlib
import json
import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
OUT = ROOT / "THIRD-PARTY-NOTICES.txt"
TARGET = "x86_64-unknown-linux-gnu"
VENDORED = "crates/toskr-server/web/vendor/loro"

PERMISSIVE = {
    "0BSD", "Apache-2.0", "Apache-2.0 WITH LLVM-exception", "BSD-1-Clause",
    "BSD-2-Clause", "BSD-3-Clause", "BSL-1.0", "CDLA-Permissive-2.0", "ISC",
    "MIT", "Unicode-3.0", "Unlicense", "Zlib",
}
# Copyleft by file, allowed for these two alone; see the licence decision.
MPL = {"imbl", "imbl-sized-chunks"}

MIT = """\
Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE."""

HEAD = """\
THIRD-PARTY NOTICES

Ratatoskr's own code is under the Apache License 2.0, in LICENSE. The toskr
binary is built from the software below, each part under its own licence.
Where a part offers a choice that includes the MIT licence, it is used under
the MIT licence, and only that text is given.

This file is written by scripts/third_party.py. Do not edit it by hand.

SOURCE CODE. Each crate's source, as used here and unmodified, can be
downloaded from the address beside its name. That includes imbl and
imbl-sized-chunks, which are under the Mozilla Public License 2.0.

NOT CRATES
"""

EXTRA = """\
SQLite, compiled in by the crate libsqlite3-sys, is in the public domain.
https://sqlite.org/copyright.html

The Rust standard library is linked in, under MIT OR Apache-2.0, copyright
The Rust Project Contributors, with the parts it is made of under their own
permissive licences. https://github.com/rust-lang/rust/blob/master/COPYRIGHT

loro-crdt {engine}, the engine of the web client, is Loro compiled to
WebAssembly by its authors, and is carried in the binary as they published it,
under the MIT licence. Their build holds the Rust crates it depends on: most
are listed here, imbl and imbl-sized-chunks among them, and some, such as
wasm-bindgen (MIT OR Apache-2.0), are not. Its full list is the Cargo.lock of
its source, https://github.com/loro-dev/loro.
https://www.npmjs.com/package/loro-crdt/v/{engine}
"""


def run(*args):
    return subprocess.run(
        args, cwd=ROOT, check=True, stdout=subprocess.PIPE, encoding="utf-8"
    ).stdout


def linked():
    """The (name, version) of every crate compiled into the binary."""
    # Not proc-macros or build scripts: they run while building only.
    out = run("cargo", "tree", "--locked", "-p", "toskr", "-e", "normal,no-proc-macro",
              "--target", TARGET, "--prefix", "none", "--format", "{p}")
    found = set()
    for line in out.splitlines():
        match = re.match(r"(\S+) v(\S+)", line)
        if match:
            found.add(match.groups())
    return found


def licences_of(expression):
    """Every licence named in an SPDX expression."""
    text = expression.replace("/", " OR ")
    parts = re.split(r"\s+(?:OR|AND)\s+|[()]", text)
    return {part.strip() for part in parts if part.strip()}


def texts_of(package):
    """The licence and notice files a crate ships, or what stands for them."""
    directory = Path(package["manifest_path"]).parent
    named = [
        path for path in sorted(directory.iterdir())
        if path.is_file()
        and re.match(r"(licen[cs]e|copying|notice|copyright|unlicense)", path.name, re.I)
    ]
    # Some keep one text for each licence in a directory.
    for path in sorted(directory.glob("LICENSES/*")):
        named.append(path)
    expression = package["license"] or ""
    texts = {p: p.read_text(encoding="utf-8", errors="replace") for p in named}
    if " AND " not in expression and "MIT" in licences_of(expression):
        mit = {
            p: text for p, text in texts.items()
            if re.search(r"notice|copyright", p.name, re.I)
            or "permission is hereby granted" in " ".join(text.lower().split())
        }
        if any("permission is hereby granted" in " ".join(t.lower().split()) for t in mit.values()):
            return list(mit.values())
        by = ", ".join(package["authors"]) or f"the authors of {package['name']}"
        return [f"MIT License\n\n(This crate ships no licence text. Its manifest names as authors: {by})\n\n{MIT}"]
    if not texts:
        sys.exit(f"{package['name']} {package['version']} ({expression}) ships no licence text: "
                 "find it and add it to scripts/third_party.py")
    return list(texts.values())


def vendored_engine():
    """The version of the vendored engine, once its files are found unchanged."""
    directory = ROOT / VENDORED
    for line in (directory / "SHA256SUMS").read_text(encoding="utf-8").splitlines():
        digest, name = line.split(maxsplit=1)
        if hashlib.sha256((directory / name.lstrip("*")).read_bytes()).hexdigest() != digest:
            sys.exit(f"{VENDORED}/{name} is not the file SHA256SUMS lists")
    said = re.search(r"version\s+(\d+\.\d+\.\d+)", (directory / "README.md").read_text(encoding="utf-8"))
    if not said:
        sys.exit(f"{VENDORED}/README.md does not say which version it is")
    return said.group(1)


def tidy(text):
    lines = [line.rstrip() for line in text.replace("\r\n", "\n").replace("\f", "").split("\n")]
    return "\n".join(lines).strip("\n")


def build():
    metadata = json.loads(run("cargo", "metadata", "--locked", "--format-version", "1"))
    wanted = linked()
    engine = vendored_engine()
    ours = set(metadata["workspace_members"])
    for package in metadata["packages"]:
        if package["source"] is None and package["id"] not in ours:
            sys.exit(f"{package['name']} is a crate from a path outside the workspace: "
                     "add its notice to scripts/third_party.py")
    packages = sorted(
        (p for p in metadata["packages"]
         if p["source"] and (p["name"], p["version"]) in wanted),
        key=lambda p: (p["name"], p["version"]),
    )
    rows, groups = [], {}
    for package in packages:
        name, version, expression = package["name"], package["version"], package["license"]
        if not expression:
            sys.exit(f"{name} {version} declares no licence")
        allowed = PERMISSIVE | ({"MPL-2.0", "MPL-2.0+"} if name in MPL else set())
        # A choice is fine when one side of it is; anything else must all be.
        named = licences_of(expression)
        choice = " AND " not in expression
        if not (named & allowed if choice else named <= allowed):
            sys.exit(f"{name} {version} is under {expression}, which is not on the list")
        rows.append(f"{name} {version}\n    {expression}\n"
                    f"    https://crates.io/crates/{name}/{version}")
        for text in texts_of(package):
            text = tidy(text)
            key = " ".join(text.split())
            groups.setdefault(key, (text, []))[1].append(f"{name} {version}")
    vendored = tidy((ROOT / VENDORED / "LICENSE").read_text(encoding="utf-8"))
    groups.setdefault(" ".join(vendored.split()), (vendored, []))[1].append(f"loro-crdt {engine}")
    rule = "=" * 78
    out = [HEAD, EXTRA.replace("{engine}", engine), f"CRATES ({len(rows)})\n", "\n".join(rows), "\nLICENCE TEXTS\n"]
    for text, users in groups.values():
        out.append(f"{rule}\nFor: {', '.join(users)}\n{rule}\n\n{text}\n")
    return "\n".join(out)


def main():
    text = build()
    if "--check" in sys.argv[1:]:
        if not OUT.exists() or OUT.read_text(encoding="utf-8") != text:
            sys.exit(f"{OUT.name} is not up to date: run python3 scripts/third_party.py")
        return
    OUT.write_text(text, encoding="utf-8")
    print(f"wrote {OUT.name}: {len(text)} bytes")


if __name__ == "__main__":
    main()
