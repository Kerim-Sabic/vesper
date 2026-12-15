"""Offline consistency check of the ZIP, MSIX and App Installer descriptor.
Use after installer.ps1, which checks the signature. Does not install a package.
"""
import base64
import hashlib
from pathlib import Path
import sys
from urllib.parse import quote, urlparse
from xml.etree import ElementTree as ET
from zipfile import ZipFile

dist = Path(__file__).resolve().parents[1] / "dist"
prefix = "Vesper" if "--production" in sys.argv else "Vesper-development"
msix = dist / (prefix + "-x64.msix")
feed = dist / (prefix + ".appinstaller")
expected = {"Vesper.exe", "Start here.txt", "Third party notices.txt"}


def verify():
    for line in (dist / "SHA256SUMS.txt").read_text(encoding="utf-8").splitlines():
        sha, name = line.split("  ", 1)
        assert name == Path(name).name
        assert hashlib.sha256((dist / name).read_bytes()).hexdigest() == sha, name
    desc = ET.parse(feed).getroot()
    main = desc.find("{*}MainPackage")
    assert main is not None
    updates = desc.find("{*}UpdateSettings")
    assert updates is not None
    assert updates.find("{*}AutomaticBackgroundTask") is not None
    launch = updates.find("{*}OnLaunch")
    assert launch is not None and int(launch.get("HoursBetweenUpdateChecks")) == 6
    base = desc.get("Uri").rsplit("/", 1)[0]
    assert desc.get("Uri") == base + "/" + feed.name
    assert main.get("Uri") == base + "/" + msix.name
    assert urlparse(base).scheme == "https"
    if "--production" in sys.argv:
        assert urlparse(base).hostname not in ("localhost", "127.0.0.1", "::1")
        assert main.get("Name") == "KerimSabic.Vesper"
    else:
        assert urlparse(base).hostname == "localhost"
        assert main.get("Name") == "Vesper.LocalTest"
    count = 0
    with ZipFile(msix) as package, ZipFile(dist / "Vesper-Windows-x64.zip") as portable:
        assert package.testzip() is None and portable.testzip() is None
        assert len(portable.namelist()) == len(expected) and set(portable.namelist()) == expected
        for name in expected:
            assert package.read(quote(name)) == portable.read(name) == (dist / name).read_bytes()
        notices = portable.read("Third party notices.txt")
        for license_file in (dist.parent / "third_party" / "rnnoise").glob("LICENSE*"):
            assert license_file.read_text(encoding="utf-8").encode() in notices.replace(b"\r\n", b"\n")
        identity = ET.fromstring(package.read("AppxManifest.xml")).find("{*}Identity")
        assert identity is not None
        for field in ("Publisher", "Version", "Name", "ProcessorArchitecture"):
            assert main.get(field) == identity.get(field), field
        assert desc.get("Version") == identity.get("Version")
        blockmap = ET.fromstring(package.read("AppxBlockMap.xml"))
        assert blockmap.get("HashMethod").endswith("#sha256")
        covered = set()
        for item in blockmap.findall("{*}File"):
            name = item.get("Name").replace("\\", "/")
            covered.add(name)
            with package.open(quote(name)) as f:
                for block in item.findall("{*}Block"):
                    actual = hashlib.sha256(f.read(65536)).digest()
                    assert actual == base64.b64decode(block.get("Hash")), name
                    count += 1
                assert f.tell() == int(item.get("Size")) and not f.read(1), name
        assert expected | {"AppxManifest.xml"} <= covered
    print(f"PASS {count} MSIX blocks, ZIP files, notices, checksums, identity and update settings")
    print("Local verification only. No Windows installation or update was attempted.")


if __name__ == "__main__":
    if not __debug__:
        raise RuntimeError("Run without Python -O to retain assertions")
    verify()