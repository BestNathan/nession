"""Project a verified release into the append-only plugin Git repository tree."""

import argparse
import json
import os
import subprocess
import tempfile
from pathlib import Path

from packages import SHA, STABLE_VERSION, definition, definition_json, json_bytes, require, verify

BRANCH = "refs/heads/plugins"
MARKETPLACE = "nession-plugins"


def project(receipt, targets, *, original_definitions=False):
    source = receipt["source_sha"] if original_definitions else None
    files = {
        "README.md": definition("INSTALL.md", source),
        "release-index.json": json_bytes(receipt),
    }
    for target, location in {
        "claude": ".claude-plugin/marketplace.json",
        "codex": ".agents/plugins/marketplace.json",
    }.items():
        market = definition_json(f"{target}-marketplace.json", source)
        plugin = market["plugins"]
        require(market["name"] == MARKETPLACE and len(plugin) == 1 and plugin[0]["name"] == "nession",
                f"invalid Nession {target} marketplace identity")
        expected = "./packages/claude/nession" if target == "claude" else {
            "source": "local", "path": "./packages/standard/nession",
        }
        require(plugin[0]["source"] == expected, f"invalid Nession {target} marketplace path")
        files[location] = json_bytes(market)
    for target, tree in targets.items():
        for path, data in tree.items():
            files[f"packages/{target}/nession/{path}"] = data
    return files


def git(worktree, *args, write=False):
    env = dict(os.environ)
    if not write:
        env.pop("GIT_CONFIG_COUNT", None)
        env.pop("GIT_CONFIG_PARAMETERS", None)
        env["GIT_CONFIG_GLOBAL"] = os.devnull
        env["GIT_CONFIG_NOSYSTEM"] = "1"
        env["GIT_TERMINAL_PROMPT"] = "0"
    return subprocess.check_output(
        ["git", "-c", "core.hooksPath=/dev/null", *args], cwd=worktree, env=env,
    ).decode().strip()


def observed_refs(root, remote, tag):
    lines = git(root, "ls-remote", "--refs", "--", remote, BRANCH, tag).splitlines()
    result = {}
    for line in lines:
        oid, ref = line.split("\t")
        require(SHA.fullmatch(oid) and ref in {BRANCH, tag} and ref not in result,
                "unexpected plugin ref readback")
        result[ref] = oid
    return result


def verify_tree(root, remote, commit, tree):
    git(root, "fetch", "--no-tags", "--", remote, commit)
    require(git(root, "rev-parse", f"{commit}^{{commit}}") == commit,
            "plugin ref must name a commit directly")
    require(git(root, "rev-parse", f"{commit}^{{tree}}") == tree,
            "plugin tag conflicts with the verified distribution tree")


def publish(remote, read_remote, files):
    version = json.loads(files["release-index.json"])["version"]
    require(STABLE_VERSION.fullmatch(version), "invalid stable release version")
    tag = f"refs/tags/plugins/v{version}"
    with tempfile.TemporaryDirectory(prefix="nession-plugin-git-") as folder:
        root = Path(folder)
        git(root, "init", "--quiet", "--object-format=sha1")
        refs = observed_refs(root, read_remote, tag)
        head, tagged = refs.get(BRANCH), refs.get(tag)
        for name, data in files.items():
            path = root / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(data)
        git(root, "add", "--all", "--", ".")
        tree = git(root, "write-tree")
        if tagged:
            verify_tree(root, read_remote, tagged, tree)
            require(head is not None, "plugin version tag exists without a stable branch")
            git(root, "fetch", "--no-tags", "--", read_remote, head)
            git(root, "merge-base", "--is-ancestor", tagged, head)
            return tagged
        parents = []
        if head:
            git(root, "fetch", "--no-tags", "--", read_remote, head)
            previous = json.loads(git(root, "show", f"{head}:release-index.json"))["version"]
            require(STABLE_VERSION.fullmatch(previous)
                    and tuple(map(int, previous.split("."))) < tuple(map(int, version.split("."))),
                    "stale publication would move the stable plugin branch backwards")
            parents = ["-p", head]
        commit = git(root, "-c", "user.name=Nession Release", "-c",
                     "user.email=nession-release@users.noreply.github.com",
                     "commit-tree", tree, *parents, "-m", f"Publish Nession plugins v{version}")
        require(observed_refs(root, read_remote, tag) == refs,
                "plugin distribution changed while preparing publication")
        git(root, "push", "--atomic", "--", remote, f"{commit}:{BRANCH}", f"{commit}:{tag}", write=True)
        after = observed_refs(root, read_remote, tag)
        require(after.get(tag) == commit and after.get(BRANCH) == commit,
                "published branch and tag readback do not match the intended commit")
        verify_tree(root, read_remote, commit, tree)
        return commit


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path)
    parser.add_argument("source")
    parser.add_argument("version")
    parser.add_argument("output", type=Path)
    args = parser.parse_args()
    receipt, targets = verify(args.directory, args.source, args.version)
    args.output.mkdir(parents=True)
    for name, data in project(receipt, targets).items():
        path = args.output / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(data)


if __name__ == "__main__":
    main()
