"""Build and verify the Chrome extension assets in the Nession Release transaction."""

import argparse
import base64
import io
import json
import re
import subprocess
import zipfile
from pathlib import Path

from packages import ROOT, SECRET, digest, git, json_bytes, require, zip_bytes

RECEIPT = "chrome-extension-release.json"
FILES = {"manifest.json", "background.js", "popup.js", "popup.html", "popup.css"}
EXTENSION = ROOT / "extensions/chrome"
MV3_SEMVER = re.compile(r"^(\d+)\.(\d+)\.(\d+)(?:-[0-9A-Za-z.-]+)?(?:\+[0-9A-Za-z.-]+)?$")


def mv3_extension_version(version):
    match = MV3_SEMVER.match(str(version))
    require(match is not None, f"invalid Nession release version for MV3 manifest: {version}")
    parts = [int(p) for p in match.groups()]
    require(all(0 <= p <= 65535 for p in parts),
            f"MV3 manifest version component out of range (0..65535): {version}")
    return ".".join(str(p) for p in parts)


def archive_name(version):
    return f"nession-chrome-extension-{version}.zip"


def metadata(data, source, version):
    require(len(data) <= 4 * 1024 * 1024, "Chrome ZIP exceeds size limit")
    with zipfile.ZipFile(io.BytesIO(data)) as archive:
        require(set(archive.namelist()) == FILES and len(archive.infolist()) == len(FILES),
                "unexpected Chrome ZIP entries")
        require(all(i.compress_type == zipfile.ZIP_STORED for i in archive.infolist()),
                "invalid Chrome ZIP encoding")
        files = {name: archive.read(name) for name in FILES}
    require(zip_bytes(files) == data and not SECRET.search(data), "invalid Chrome ZIP content")
    channels = json.loads(git("show", f"{source}:crates/nession-chrome-bridge/assets/identities.json"))
    identity = channels["release"]
    key_hash = digest(base64.b64decode(identity["public_key"], validate=True))[:32]
    extension_id = "".join(chr(ord("a") + int(c, 16)) for c in key_hash)
    extension_version = mv3_extension_version(version)
    manifest = json.loads(git("show", f"{source}:extensions/chrome/manifest.json"))
    manifest.update(key=identity["public_key"], version=extension_version)
    require(json.loads(files["manifest.json"]) == manifest and extension_id == identity["id"]
            and channels["development"]["host"].encode() not in data
            and channels["development"]["public_key"].encode() not in data, "wrong Chrome release identity")
    return {"schema": 1, "tag": f"v{version}", "commit": source, "extension_version": extension_version,
            "extension_id": extension_id, "compatible_nession": version, "archive": archive_name(version),
            "size": len(data), "sha256": digest(data)}


def pack(directory, dist, source, version):
    paths = list(dist.iterdir())
    require({p.name for p in paths} == FILES and all(p.is_file() and not p.is_symlink() for p in paths),
            "unexpected Chrome build output")
    data = zip_bytes({p.name: p.read_bytes() for p in paths})
    record = metadata(data, source, version)
    directory.mkdir(parents=True, exist_ok=True)
    (directory / record["archive"]).write_bytes(data)
    (directory / RECEIPT).write_bytes(json_bytes(record))


def verify(directory, source, version):
    data = (directory / archive_name(version)).read_bytes()
    record = metadata(data, source, version)
    require((directory / RECEIPT).read_bytes() == json_bytes(record), "Chrome receipt differs from release ZIP")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("source")
    parser.add_argument("output", type=Path)
    args = parser.parse_args()
    require(git("rev-parse", "HEAD") == args.source, "checkout differs from Chrome release source")
    require(not git("status", "--porcelain", "--", "extensions/chrome",
                    "crates/nession-chrome-bridge/assets", "crates/nession-chrome/assets/visible_text.txt"),
            "dirty Chrome release inputs")
    version = json.loads(git("show", f"{args.source}:web/package.json"))["version"]
    subprocess.run(["npm", "ci"], cwd=EXTENSION, check=True)
    subprocess.run(["npm", "run", "build"], cwd=EXTENSION, check=True)
    pack(args.output, EXTENSION / "dist", args.source, version)
