"""Extend the existing Nession GitHub Release transaction with product plugins."""

import argparse
import hashlib
import json
import os
import re
import subprocess
import tempfile
from pathlib import Path

import chrome_bundle
from packages import git
from distribution import project, publish
from packages import (
    RECEIPT, ROOT, SHA, STABLE_VERSION, archive_name, digest, require, targets_for, verify,
)

REPO = "BestNathan/nession"
REMOTE = f"https://github.com/{REPO}.git"
CHECKSUMS = "checksums.txt"


def checksum_bytes(hashes):
    return "".join(f"{value}  {name}\n" for name, value in sorted(hashes.items())).encode()


def file_digest(path):
    with path.open("rb") as file:
        return hashlib.file_digest(file, "sha256").hexdigest()


def expected_names(version, receipt, chrome=True):
    platforms = ["linux-amd64", "linux-arm64", "darwin-amd64", "darwin-arm64"]
    binaries = {f"nession-{version}-{platform}.tar.gz" for platform in platforms}
    plugins = {item["archive"] for item in receipt["targets"].values()} | {RECEIPT}
    if chrome:
        plugins |= {chrome_bundle.archive_name(version), chrome_bundle.RECEIPT}
    return binaries | plugins | {"install.sh"}, plugins


def prepare(directory, checksums, source, version):
    receipt, _ = verify(directory, source, version)
    chrome_bundle.verify(directory, source, version)
    names, plugins = expected_names(version, receipt)
    require({p.name for p in directory.iterdir()} == names, "unexpected or missing release assets")
    hashes = {}
    for name in names:
        path = directory / name
        require(path.is_file() and not path.is_symlink(), f"invalid release asset: {name}")
        hashes[name] = file_digest(path)
    expected = names - plugins - {"install.sh"}
    actual = {}
    for path in sorted(checksums.glob("checksums-*.txt")):
        for line in path.read_text().splitlines():
            match = re.fullmatch(r"([a-f0-9]{64}) [ *](\S+)", line)
            require(match and match[2] in expected and match[2] not in actual,
                    f"unexpected or repeated native checksum in {path.name}")
            actual[match[2]] = match[1]
    require(actual == {name: hashes[name] for name in expected}, "native checksum mismatch")
    (directory / CHECKSUMS).write_bytes(checksum_bytes(hashes))
    return {**hashes, CHECKSUMS: file_digest(directory / CHECKSUMS)}


def gh(token, *args, json_input=None):
    env = dict(os.environ, GH_TOKEN=token)
    command = ["gh", *args]
    if json_input is not None:
        command += ["--input", "-"]
    result = subprocess.run(command, cwd=ROOT, env=env, text=True, capture_output=True,
                            input=json.dumps(json_input) if json_input is not None else None, timeout=600)
    return result


def checked(result):
    require(result.returncode == 0, result.stderr.strip() or "GitHub operation failed")
    return result.stdout


def api(token, path, payload=None):
    result = gh(token, "api", f"repos/{REPO}/{path}", json_input=payload)
    if result.returncode and "HTTP 404" in result.stderr and payload is None:
        return None
    return json.loads(checked(result))


def source_tag(token, source, version, create=False):
    ref = f"tags/v{version}"
    tagged = api(token, f"git/ref/{ref}")
    if tagged is None and create:
        tagged = api(token, "git/refs", {"ref": f"refs/{ref}", "sha": source})
    require(tagged and tagged["ref"] == f"refs/{ref}"
            and tagged["object"] == {"type": "commit", "sha": source,
                                     "url": f"https://api.github.com/repos/{REPO}/git/commits/{source}"},
            f"source tag v{version} does not resolve directly to {source}")


def load_release(token, version, *, include_draft=False):
    release = api(token, f"releases/tags/v{version}")
    if release is None and include_draft:
        lookup = gh(token, "release", "view", f"v{version}", "-R", REPO,
                    "--json", "databaseId")
        if lookup.returncode == 0:
            identifier = json.loads(lookup.stdout)["databaseId"]
            require(isinstance(identifier, int) and identifier > 0, "invalid draft Release ID")
            release = api(token, f"releases/{identifier}")
        else:
            require(lookup.stderr.strip() == "release not found", lookup.stderr.strip())
    if release:
        require(release["tag_name"] == f"v{version}" and release["prerelease"] is False,
                "release has unexpected tag or prerelease state")
    return release


def check_remote_assets(release, hashes, directory, complete=True):
    actual = set()
    for asset in release["assets"]:
        name = asset["name"]
        require(name not in actual and name in hashes
                and asset["state"] == "uploaded"
                and isinstance(asset["size"], int) and asset["size"] > 0
                and asset["digest"] == f"sha256:{hashes[name]}"
                and (directory is None or asset["size"] == (directory / name).stat().st_size),
                f"remote release asset differs: {name}")
        actual.add(name)
    if complete:
        require(actual == hashes.keys(), "remote release is missing required assets")
    return actual


def release_notes(source, version):
    return "\n".join([
        f"## Nession v{version}", "",
        os.environ["RELEASE_IMAGE_NOTES"].strip(),
        "", "### Native downloads and Agent Plugins", "",
        "Native Linux and macOS archives are available for amd64 and arm64.",
        "Choose the standard, Skills-only, Claude Code, or Antigravity ZIP and verify it against `checksums.txt`.",
        f"[Install and configure the product plugin](https://github.com/{REPO}/blob/{source}/plugins/product/nession/INSTALL.md).",
    ])


def create_release(directory, checksums, source, version, writer, reader):
    hashes = prepare(directory, checksums, source, version)
    tag = f"v{version}"
    source_tag(writer, source, version)
    release = load_release(writer, version, include_draft=True)
    if not release:
        checked(gh(writer, "release", "create", tag, "-R", REPO, "--draft", "--verify-tag",
                   "--title", tag, "--generate-notes", "--notes",
                   release_notes(source, version)))
        release = load_release(writer, version, include_draft=True)
    require(release, "draft Release did not appear")
    actual = check_remote_assets(release, hashes, directory, complete=not release["draft"])
    if release["draft"]:
        missing = sorted(hashes.keys() - actual)
        if missing:
            checked(gh(writer, "release", "upload", tag, "-R", REPO,
                       *[str(directory / name) for name in missing]))
        check_remote_assets(load_release(writer, version, include_draft=True), hashes, directory)
        checked(gh(writer, "release", "edit", tag, "-R", REPO, "--draft=false"))
    source_tag(reader, source, version)
    published = load_release(reader, version)
    require(published and not published["draft"], "public Release readback unavailable")
    check_remote_assets(published, hashes, directory)


def fetch_published(reader, source, version, folder):
    source_tag(reader, source, version)
    release = load_release(reader, version)
    require(release and not release["draft"], "plugin distributor requires a public stable Release")
    names = [archive_name(target, version) for target in targets_for(source)]
    chrome = bool(git("ls-tree", source, "--", "scripts/agent-plugins/chrome_bundle.py"))
    if chrome:
        names.extend([chrome_bundle.RECEIPT, chrome_bundle.archive_name(version)])
    for name in names + [RECEIPT, CHECKSUMS]:
        assets = [asset for asset in release["assets"] if asset["name"] == name]
        require(len(assets) == 1 and 0 < assets[0]["size"] <= 32 * 1024 * 1024
                and assets[0]["state"] == "uploaded", f"invalid published plugin asset: {name}")
        checked(gh(reader, "release", "download", f"v{version}", "-R", REPO,
                   "--pattern", name, "--dir", str(folder)))
        data = (folder / name).read_bytes()
        require(len(data) == assets[0]["size"] and assets[0]["digest"] == f"sha256:{digest(data)}",
                f"published plugin asset readback differs: {name}")
    receipt, targets = verify(folder, source, version, original_definitions=True)
    expected, plugins = expected_names(version, receipt, chrome)
    if chrome:
        chrome_bundle.verify(folder, source, version)
    checksums = (folder / CHECKSUMS).read_bytes()
    hashes = {}
    for line in checksums.decode().splitlines():
        match = re.fullmatch(r"([0-9a-f]{64})  (\S+)", line)
        require(match and match[2] in expected and match[2] not in hashes, "invalid release checksum record")
        hashes[match[2]] = match[1]
    require(hashes.keys() == expected and checksums == checksum_bytes(hashes)
            and all(file_digest(folder / name) == hashes[name] for name in plugins),
            "published checksum receipt is incomplete or differs")
    check_remote_assets(release, {**hashes, CHECKSUMS: digest(checksums)}, None)
    return receipt, targets


def distribution_summary(source, version, commit):
    tag = f"plugins/v{version}"
    print(f"Verified {tag} at {commit}")
    summary = os.environ.get("GITHUB_STEP_SUMMARY")
    if summary:
        with Path(summary).open("a", encoding="utf-8") as stream:
            stream.write(
                f"## Agent Plugin Git distribution\n"
                f"- Release: [v{version}](https://github.com/{REPO}/releases/tag/v{version})\n"
                f"- Source: `{source}`\n"
                f"- Distribution: `{tag}` at `{commit}`\n"
                "- Outcome: Verified public Release assets and independent Git ref and tree readback.\n"
                f"- Recovery: Rerun the failed job or dispatch on Main as the repository owner "
                f"with `plugin_version={version}` and `plugin_source={source}`.\n"
            )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("mode", choices=["reserve", "create", "readback", "distribute"])
    parser.add_argument("source")
    parser.add_argument("version")
    parser.add_argument("--assets", type=Path)
    parser.add_argument("--checksums", type=Path)
    args = parser.parse_args()
    require(os.environ.get("GITHUB_REPOSITORY") == REPO
            and os.environ.get("GITHUB_REF") == "refs/heads/main"
            and SHA.fullmatch(args.source) and STABLE_VERSION.fullmatch(args.version),
            "Release publication requires the trusted Nession main workflow and exact release identity")
    reader = os.environ["GH_TOKEN"]
    event = os.environ.get("GITHUB_EVENT_NAME")
    if args.mode == "reserve":
        require(args.source == os.environ["GITHUB_SHA"] and event == "push",
                "release source or event differs from the trusted push")
        source_tag(reader, args.source, args.version, create=True)
    elif args.mode == "create":
        if event == "push":
            require(args.source == os.environ["GITHUB_SHA"],
                    "release source or event differs from the trusted push")
        elif event == "workflow_dispatch":
            require(os.environ.get("GITHUB_ACTOR") == "BestNathan",
                    "macOS release recovery requires the repository owner")
            subprocess.run(["git", "merge-base", "--is-ancestor", args.source, os.environ["GITHUB_SHA"]],
                           check=True, cwd=ROOT)
        else:
            require(False, "release source or event differs from the trusted push")
        create_release(args.assets, args.checksums, args.source, args.version, reader, reader)
    else:
        subprocess.run(["git", "merge-base", "--is-ancestor", args.source, os.environ["GITHUB_SHA"]],
                       check=True, cwd=ROOT)
        with tempfile.TemporaryDirectory(prefix="nession-release-readback-") as temp:
            receipt, targets = fetch_published(reader, args.source, args.version, Path(temp))
            if args.mode == "distribute":
                commit = publish(REMOTE, REMOTE, project(receipt, targets, original_definitions=True))
                distribution_summary(args.source, args.version, commit)
            else:
                print(f"Verified public Release v{args.version} from {args.source}")


if __name__ == "__main__":
    main()
