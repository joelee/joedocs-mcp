#!/usr/bin/env bash
# Makes dist/licenses/rust-crates.html: the licences of the Rust crates
# compiled into joedocs for its release targets (JD-153 REQ-12, D-01), with
# cargo-about from Cargo.lock, about.toml and about.hbs. It fails on a
# licence about.toml does not accept. cargo-about's templates cannot read
# files, so the NOTICE files the crates ship (Apache-2.0's section 4(d)) are
# added after, where about.hbs has `<!-- NOTICES -->`.
#
# Usage: scripts/licence-notices.sh (`just licence-notices`; the release
# workflow runs it before packaging). Needs cargo-about and python3.
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
cd "$root"
out="dist/licenses/rust-crates.html"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

cargo about generate --locked --fail about.hbs -o "$work/page.html"
cargo about generate --locked --fail --format json -o "$work/crates.json"
mkdir -p "$(dirname "$out")"
python3 -I - "$work/crates.json" "$work/page.html" "$out" <<'PY'
import html
import json
import os
import sys

crates_json, page, out = sys.argv[1:4]
with open(crates_json, encoding="utf-8") as f:
    crates = json.load(f)["crates"]
sections = []
for package in sorted(
    (entry["package"] for entry in crates),
    key=lambda p: (p["name"], p["version"]),
):
    folder = os.path.dirname(package["manifest_path"])
    for name in sorted(os.listdir(folder)):
        path = os.path.join(folder, name)
        if not name.upper().startswith("NOTICE") or not os.path.isfile(path):
            continue
        with open(path, encoding="utf-8", errors="replace") as f:
            text = f.read()
        sections.append(
            "<li class=\"license\">\n<h3>{} {}: {}</h3>\n<pre>{}</pre>\n</li>".format(
                html.escape(package["name"]),
                html.escape(package["version"]),
                html.escape(name),
                html.escape(text),
            )
        )
if sections:
    block = "<h2 id=\"notices\">NOTICE files</h2>\n<ul>\n{}\n</ul>".format("\n".join(sections))
else:
    block = "<h2 id=\"notices\">NOTICE files</h2>\n<p>None of these crates ships a NOTICE file.</p>"
with open(page, encoding="utf-8") as f:
    text = f.read()
marker = "<!-- NOTICES -->"
if text.count(marker) != 1:
    sys.exit("about.hbs must hold " + marker + " once")
with open(out, "w", encoding="utf-8") as f:
    f.write(text.replace(marker, block))
print("licence-notices: wrote {} ({} crates, {} NOTICE files)".format(out, len(crates), len(sections)))
PY
