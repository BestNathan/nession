"""Project a verified release into the append-only plugin Git repository tree."""

import argparse
import json
import os
import subprocess
import tempfile
from pathlib import Path

from packages import (
    SHA, STABLE_VERSION, definition, definition_json, distribution_root, json_bytes, require, verify,
)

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
        plugins = market["plugins"]
        require(market["name"] == MARKETPLACE, f"invalid Nession {target} marketplace identity")
        if target == "claude":
            require(
                len(plugins) == 1
                and plugins[0]["name"] == "nession"
                and plugins[0]["source"] == f"./{distribution_root('claude')}",
                "invalid Nession claude marketplace identity or path",
            )
        else:
            expected_entries = [("nession", f"./{distribution_root('standard')}")]
            if "skills" in targets:
                expected_entries.append(("nession-skills", f"./{distribution_root('skills')}"))
            require(len(plugins) == len(expected_entries),
                    f"unexpected Nession codex marketplace entries: {len(plugins)}")
            for entry, (expected_name, expected_path) in zip(plugins, expected_entries):
                require(
                    entry["name"] == expected_name
                    and entry["source"] == {"source": "local", "path": expected_path},
                    f"invalid Nession codex marketplace entry for {expected_name}",
                )
        files[location] = json_bytes(market)
    for target, tree in targets.items():
        root = distribution_root(target)
        require(receipt["targets"][target]["root"] == root,
                f"receipt distribution root mismatch for {target}")
        for path, data in tree.items():
            files[f"{root}/{path}"] = data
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
