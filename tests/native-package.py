"""Build the license index or package the current native static Windows build."""
from pathlib import Path
import hashlib
import json
import os
import shutil
import subprocess
import sys
import zipfile

ROOT = Path(__file__).resolve().parents[1]
os.chdir(ROOT)
target = "x86_64-pc-windows-msvc"
info = json.loads(subprocess.check_output([
    "cargo","metadata","--format-version","1","--locked","--offline","--filter-platform",target]))
packages = sorted(info["packages"], key=lambda item: (item["name"], item["version"]))
version = next(p["version"] for p in packages if p["name"]=="vesper")
notices = ROOT/"third_party"/"Windows-notices.txt"
apache=next(Path(p["manifest_path"]).parent/"LICENSE-APACHE" for p in packages
            if (Path(p["manifest_path"]).parent/"LICENSE-APACHE").is_file())
sections={}
for p in packages:
    if p["name"] in ("vesper","vesper-audio","vesper-video","vesper-files"):
        continue
    folder=Path(p["manifest_path"]).parent
    files=[f for f in sorted(folder.iterdir()) if f.is_file() and f.name.upper().startswith(
        ("LICENSE","LICENCE","COPYING","NOTICE","COPYRIGHT","UNLICENSE"))]
    if p["license_file"]:
        f=folder/p["license_file"]
        if f.is_file() and f not in files: files.append(f)
    if p["name"]=="epaint_default_fonts":
        files.extend(sorted((folder/"fonts").glob("*.txt")))
    if p["name"]=="clipboard-win":
        files.append(ROOT/"third_party"/"Boost-1.0.txt")
    if not files:
        assert "Apache-2.0" in (p["license"] or ""), p["name"]
        files.append(apache)
    for f in files:
        text=f.read_text("utf-8",errors="replace").strip()
        sections.setdefault(text,set()).add(
            f"{p['name']} {p['version']}   {p['license'] or ''}   https://crates.io/crates/{p['name']}/{p['version']}")
output = [f"Vesper {version}  |  Third-party notices",
    "From the locked Windows dependency graph, including build tools and bundled fonts.",
    "The per-package license identifiers below also cover packages offered under more than one license."]
for body, names in sections.items():
    output.extend(["\n"+"="*72, "\n".join(sorted(names)), "",body])
raw=("\n".join(output)+"\n").encode("utf-8")
if "--notices" in sys.argv:
    notices.write_bytes(raw)
    print("Notice index",len(packages),"packages",len(sections),"texts")
    raise SystemExit
assert notices.read_bytes()==raw, "Regenerate notices before rebuilding"
binary=Path(info["target_directory"])/target/"release"/"vesper.exe"
dest=ROOT/"dist"/("native-"+version)
dest.mkdir(parents=True,exist_ok=True)
name="Vesper-"+version+"-Windows-x64"
exe=dest/(name+".exe")
content=binary.read_bytes()
assert content[:2]==b"MZ" and raw[:150] in content
for unexpected in [b"vcruntime140.dll",b"msedge.exe",b"ffmpeg.exe",b"webview2loader.dll",b"c:\\users\\kerim",b"d:\\vesper-build-kerim"]:
    assert unexpected not in content.lower(),unexpected
shutil.copyfile(binary,exe)
archive=dest/(name+".zip")
with zipfile.ZipFile(archive,"w",compression=zipfile.ZIP_DEFLATED,compresslevel=8) as z:
    z.write(exe,"Vesper.exe")
    z.write(notices,"Third-party notices.txt")
    z.write(ROOT/"START.txt","Start here.txt")
with zipfile.ZipFile(archive) as z:
    assert z.testzip() is None and z.read("Vesper.exe")==content
lines=[]
for f in [exe, archive]:
    sha=hashlib.sha256(f.read_bytes()).hexdigest()
    lines.append(sha+"  "+f.name)
    print(f, f.stat().st_size,sha)
(dest/"SHA256SUMS.txt").write_text("\n".join(lines)+"\n",encoding="utf-8")
