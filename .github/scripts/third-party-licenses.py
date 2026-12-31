#!/usr/bin/env python3
"""Renders THIRD-PARTY-LICENSES.txt from `cargo about generate --format json`.

    third-party-licenses.py <cargo-about.json> <output>

Called by third-party-licenses.sh. cargo-about (about.toml) resolves which
crates are linked and finds each one's licence files; this renders them as
plain text and fails when the result contains an unfilled licence-template
placeholder such as <year>, <owner> or <copyright holders>.
Standard library only.
"""

import json
import re
import sys
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
RULE = "-" * 80

# Placeholders of the SPDX licence templates, and SPDX template markup.
PLACEHOLDER = re.compile(
    r"<\s*(year|owner|copyright holders?|name of (the )?(author|copyright (owner|holder))|organi[sz]ation|program|one line[^>]*)\s*>"
    r"|<<[^>]*>>|<(begin|end)Optional[^>]*>"
    r"|\[(yyyy|year|name of copyright owner|fullname)\]",
    re.I,
)
# The Apache-2.0 text ends with a how-to appendix that is part of the
# licence itself and keeps its [yyyy] / [name of copyright owner] example.
APACHE_APPENDIX = re.compile(
    r"APPENDIX: How to apply the Apache License to your work\..*?limitations under the License\.", re.S
)
# The copyright line of a standard (template) text, for crates that publish
# no licence file of their own.
TEMPLATE_COPYRIGHT = re.compile(r"^[ \t]*Copyright \(c\) <year> <(copyright holders|owner)>\.?[ \t]*$", re.M)
# SPDX template markup that some crates ship inside their own licence file.
SPDX_MARKUP = re.compile(r"<<(?:beginOptional|endOptional)[^>]*>>")
LICENCE_FILE = re.compile(r"(?i)^(un)?licen[cs]e|^copying|^notice|^copyright|^authors")
SPDX_VAR = re.compile(r"<<var;[^>]*?original=(.*?);match=[^>]*>>")


def clean(text: str) -> str:
    text = SPDX_VAR.sub(lambda m: m.group(1), text)
    text = SPDX_MARKUP.sub("", text)
    return text.replace("\r\n", "\n").rstrip() + "\n"


def crate_label(c: dict) -> str:
    return f"{c['name']} {c['version']}"


def main() -> int:
    data = json.load(open(sys.argv[1], encoding="utf-8"))
    out_path = Path(sys.argv[2])
    toolchain = tomllib.load(open(ROOT / "rust-toolchain.toml", "rb"))["toolchain"]["channel"]

    crates = {}  # (name, version) -> crate
    for lic in data["licenses"]:
        for u in lic["used_by"]:
            c = u["crate"]
            crates[(c["name"], c["version"])] = c
    # cargo-about merges identical texts and keeps one source path per group,
    # so whether a crate published its own file is decided per crate: does
    # one of its licence files hold exactly the group's text?
    def licence_files(c: dict) -> list:
        d = Path(c["manifest_path"]).parent
        return sorted(p for p in d.iterdir() if p.is_file() and LICENCE_FILE.match(p.name))

    def ships_text(c: dict, text: str) -> bool:
        want = clean(text)
        return any(clean(p.read_text(encoding="utf-8", errors="replace")) == want for p in licence_files(c))

    no_file = sorted({(u["crate"]["name"], u["crate"]["version"])
                      for lic in data["licenses"] if not lic["source_path"]
                      for u in lic["used_by"] if not ships_text(u["crate"], lic["text"])})
    by_licence = {}
    for lic in data["licenses"]:
        by_licence.setdefault((lic["name"], lic["id"]), set()).update(
            (u["crate"]["name"], u["crate"]["version"]) for u in lic["used_by"])

    w = []
    w += [
        "Loudnorm: third-party software licences",
        "=======================================",
        "",
        "The Loudnorm app is built with the Rust standard library and with Rust",
        "crates by other authors. Their licence notices follow, grouped by licence",
        "text; each group lists the crates (name and version) it covers.",
        "",
        "Most crates publish their licence file, and their own text is reproduced",
        f"here. {len({n for n, _ in no_file})} crates ({len(no_file)} crate versions) publish no licence file: they are",
        "listed with the standard text of the licence they declare, together with",
        "the authors and repository named in their manifest.",
        "",
        "The audio engine (ffmpeg, ffprobe) is separate: its licences are in the",
        "LICENSES folder next to this file.",
        "",
        "This file is generated from Cargo.lock by cargo-about (about.toml) and",
        ".github/scripts/third-party-licenses.py, for the crates linked on",
        "x86_64 Linux, x86_64 Windows and macOS (arm64 and x86_64).",
        "",
        f"Crates: {len({n for n, _ in crates})} ({len(crates)} crate versions), plus the Rust standard library.",
        "Licences, with the number of crate versions under each (a crate counts",
        "under every licence whose text it ships, and a crate that offers a choice",
        "of licences counts under the one used here):",
    ]
    for (name, ident), members in sorted(by_licence.items(), key=lambda kv: (-len(kv[1]), kv[0][1])):
        w.append(f"  {name} ({ident}): {len(members)}")

    w += [
        "",
        RULE,
        "The Rust standard library (std, core, alloc), Rust " + toolchain,
        "Licence: MIT OR Apache-2.0 (used here under MIT)",
        "Copyright: The Rust Project Developers (see https://thanks.rust-lang.org)",
        "",
        "Some parts carry their own notices (for example the Unicode data tables in",
        "core, Unicode-3.0). The complete list for this toolchain is the file",
        "share/doc/rust/COPYRIGHT-library.html of the Rust " + toolchain + " distribution, and",
        f"https://github.com/rust-lang/rust/blob/{toolchain}/COPYRIGHT.",
        "",
        "MIT License",
        "",
        "Copyright (c) The Rust Project Developers",
        "",
        "Permission is hereby granted, free of charge, to any person obtaining a copy",
        'of this software and associated documentation files (the "Software"), to deal',
        "in the Software without restriction, including without limitation the rights",
        "to use, copy, modify, merge, publish, distribute, sublicense, and/or sell",
        "copies of the Software, and to permit persons to whom the Software is",
        "furnished to do so, subject to the following conditions:",
        "",
        "The above copyright notice and this permission notice shall be included in all",
        "copies or substantial portions of the Software.",
        "",
        'THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR',
        "IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,",
        "FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE",
        "AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER",
        "LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,",
        "OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE",
        "SOFTWARE.",
    ]

    for lic in data["licenses"]:
        used = [u["crate"] for u in lic["used_by"]]
        text = clean(lic["text"])
        w += ["", RULE, f"{lic['name']} ({lic['id']})", "Used by:"]
        w += [f"  - {crate_label(c)}" for c in used]
        if lic["id"] == "MPL-2.0":
            w += ["", "Source code of these crates, used unmodified (MPL-2.0 section 3.2):"]
            w += [f"  - https://crates.io/crates/{c['name']}/{c['version']}" for c in used]
        bare = [c for c in used if (c["name"], c["version"]) in no_file]
        if not lic["source_path"] and bare:
            w += ["", ("These crates publish" if len(bare) > 1 else "This crate publishes") +
                  " no licence file. The text below is the standard text",
                  "of the licence declared. Copyright: the authors, as named in each",
                  "crate's manifest:"]
            for c in bare:
                authors = ", ".join(c.get("authors") or []) or "the crate's authors"
                repo = c.get("repository") or f"https://crates.io/crates/{c['name']}"
                w.append(f"  - {crate_label(c)}: {authors} ({repo})")
            text = TEMPLATE_COPYRIGHT.sub("Copyright (c) the authors named above.", text)
        w += ["", text.rstrip()]

    result = "\n".join(w) + "\n"

    # A crate that does ship a licence file must never fall back to the
    # standard text: that is how blank notices slipped in. Such a crate
    # needs a clarification in about.toml.
    with_text = {(u["crate"]["name"], u["crate"]["version"])
                 for lic in data["licenses"] if lic["source_path"] for u in lic["used_by"]}
    missed = []
    for key in no_file:
        if key in with_text:
            continue
        files = [p.name for p in licence_files(crates[key])]
        if files:
            missed.append(f"{crate_label(crates[key])}: {', '.join(files)}")
    if missed:
        print("::error::these crates ship licence files that cargo-about did not use; "
              "add a [<crate>.clarify] entry to about.toml:", file=sys.stderr)
        for m in missed:
            print("  " + m, file=sys.stderr)
        return 1

    found = sorted({m.group(0) for m in PLACEHOLDER.finditer(APACHE_APPENDIX.sub("", result))})
    if found:
        print(f"::error::unfilled licence-template placeholders in the output: {found}", file=sys.stderr)
        for block in result.split(RULE):
            if PLACEHOLDER.search(APACHE_APPENDIX.sub("", block)):
                print("  in: " + block.strip().split("\n", 1)[0], file=sys.stderr)
        return 1

    out_path.write_text(result, encoding="utf-8")
    print(f"{out_path}: {len({n for n, _ in crates})} crates ({len(crates)} crate versions), "
          f"{len(no_file)} without a licence file", file=sys.stderr)
    return 0


if __name__ == "__main__":
    sys.exit(main())
