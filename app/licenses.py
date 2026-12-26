"""Writes the licences of all libraries inside the program. Needed for every release.

  python licenses.py THIRD-PARTY-LICENSES.txt
"""
import json
import os
import subprocess
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
m = json.loads(subprocess.run(["cargo", "metadata", "--locked", "--format-version", "1"], cwd=HERE, check=True, capture_output=True).stdout)
packages, nodes = {p["id"]: p for p in m["packages"]}, {n["id"]: n for n in m["resolve"]["nodes"]}
seen, todo = set(), [i for i, p in packages.items() if p["name"] == "shutteryear"]
while todo:
    i = todo.pop()
    if i not in seen:
        seen.add(i)
        todo += [d["pkg"] for d in nodes[i]["deps"] if any(k["kind"] is None for k in d["dep_kinds"])]
used = sorted((packages[i] for i in seen if packages[i]["source"]), key=lambda p: (p["name"], p["version"]))

texts = {}
for p in used:
    folder = os.path.dirname(p["manifest_path"])
    for n in sorted(os.listdir(folder)):
        path = os.path.join(folder, n)
        if n.upper().startswith(("LICEN", "COPYING", "NOTICE", "UNLICENSE")) and os.path.isfile(path):
            with open(path, encoding="utf-8", errors="replace") as h:
                texts.setdefault("\n".join(line.rstrip() for line in h.read().strip().splitlines()), []).append(f"{p['name']} {p['version']}")

with open(sys.argv[1], "w", encoding="utf-8", newline="\n") as h:
    h.write("Shutteryear is published under the MIT License. It contains these libraries, on some systems only part of them.\n"
            "The source code of each library is at the address next to it.\n\n")
    for p in used:
        h.write(f"{p['name']} {p['version']}: {p['license'] or 'see its licence file'}, {p['repository'] or 'https://crates.io/crates/' + p['name']}\n")
    h.write("\nThe AppImage for Linux also contains WebKitGTK, GTK and other libraries from Ubuntu 24.04, mostly under the LGPL.\n"
            "Their source code and licences: https://packages.ubuntu.com/noble/\n")
    for text, names in texts.items():
        h.write("\n" + "=" * 100 + "\n" + ", ".join(names) + "\n" + "=" * 100 + "\n\n" + text + "\n")
print(len(used), "libraries,", len(texts), "texts")
