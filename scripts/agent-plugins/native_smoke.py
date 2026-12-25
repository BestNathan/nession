"""Exercise native, uncredentialed plugin installation and Skill discovery."""

import argparse
import json
import os
import queue
import re
import subprocess
import tempfile
import threading
from pathlib import Path

from distribution import MARKETPLACE, project
from packages import EXPECTED_SKILL_ROOTS, check_content, require, verify


def run(command, root, env):
    completed = subprocess.run(command, cwd=root, env=env, check=False,
                               text=True, capture_output=True, timeout=80)
    require(completed.returncode == 0,
            f"{command[0]} {command[1:3]} failed: {completed.stdout}{completed.stderr}")
    return completed.stdout


def codex_skills(root, env, marketplace, plugin_name="nession"):
    with subprocess.Popen(["codex", "app-server"], cwd=root, env=env, text=True,
                          stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                          stderr=subprocess.DEVNULL) as server:
        replies = queue.Queue()

        def read():
            for line in server.stdout:
                replies.put(json.loads(line))
            replies.put(None)

        reader = threading.Thread(target=read, daemon=True)
        reader.start()

        def send(method, params=None, request_id=None):
            message = {"jsonrpc": "2.0", "method": method}
            if params is not None:
                message["params"] = params
            if request_id is not None:
                message["id"] = request_id
            server.stdin.write(json.dumps(message) + "\n")
            server.stdin.flush()

        def response(request_id):
            for _ in range(30):
                item = replies.get(timeout=20)
                require(item is not None, "Codex app server disconnected")
                if item.get("id") == request_id:
                    require("result" in item, f"Codex app server response failed: {item}")
                    return item["result"]
            raise ValueError("Codex app server did not return the expected response")

        try:
            send("initialize", {"clientInfo": {"name": "nession-plugin-smoke", "version": "1"}}, 1)
            response(1)
            send("initialized")
            send("plugin/read", {"pluginName": plugin_name, "marketplacePath": str(marketplace)}, 2)
            return {skill["name"] for skill in response(2)["plugin"]["skills"]}
        finally:
            server.terminate()
            server.wait(timeout=10)
            reader.join(timeout=5)


def check(client, root, marketplace, env, expected, version):
    print(f"{client}: {run([client, '--version'], root, env).strip()}", flush=True)
    plugin = f"nession@{MARKETPLACE}"
    if client == "claude":
        run([client, "plugin", "validate", str(marketplace / "packages/claude/nession")], root, env)
        run([client, "plugin", "marketplace", "add", str(marketplace)], root, env)
        run([client, "plugin", "install", plugin], root, env)
        details = run([client, "plugin", "details", plugin], root, env)
        skills = re.search(r"Skills \([0-9]+\)\s+([^\n]+)", details)
        require(skills and {name.strip() for name in skills[1].split(",")} == expected, details)
        config = run([client, "plugin", "configure", plugin], root, env)
        require("required, not set" in config and "required, sensitive, not set" in config, config)
    elif client == "codex":
        run([client, "plugin", "marketplace", "add", str(marketplace), "--json"], root, env)
        install = json.loads(run([client, "plugin", "add", plugin, "--json"], root, env))
        require(install["pluginId"] == plugin and install["version"] == version, str(install))
        marketplace_path = marketplace / ".agents/plugins/marketplace.json"
        discovered = codex_skills(root, env, marketplace_path)
        require(discovered == {f"nession:{name}" for name in expected}, f"unexpected Codex Skills: {discovered}")
        skills_discovered = codex_skills(root, env, marketplace_path, plugin_name="nession-skills")
        require(skills_discovered == {f"nession-skills:{name}" for name in expected},
                f"unexpected Codex nession-skills Skills: {skills_discovered}")
    else:
        package = str(marketplace / "packages/agy/nession")
        run([client, "plugin", "validate", package, "--json"], root, env)
        run([client, "plugin", "install", package], root, env)
        installed = json.loads(run([client, "plugin", "list", "--json"], root, env))
        require(len(installed) == 1 and installed[0]["name"] == "nession"
                and installed[0]["version"] == version and installed[0]["enabled"] is False
                and set(installed[0]["skills"]) == expected, str(installed))
    print(f"{client}: discovered {', '.join(sorted(expected))}", flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path)
    parser.add_argument("source")
    parser.add_argument("version")
    parser.add_argument("clients", nargs="+", choices=["claude", "codex", "agy"])
    args = parser.parse_args()
    receipt, trees = verify(args.directory, args.source, args.version)
    expected = {skill["root_name"] for skill in receipt["skills"]}
    require(
        expected == set(EXPECTED_SKILL_ROOTS),
        f"smoke expected all product skills {sorted(EXPECTED_SKILL_ROOTS)}, got {sorted(expected)}",
    )
    for target, tree in trees.items():
        check_content(tree, target=target)
        print(f"verified packaged tree ({target}): {len(tree)} files, cross-skill links resolved", flush=True)
    with tempfile.TemporaryDirectory(prefix="nession-plugin-native-") as temporary:
        root = Path(temporary).resolve()
        marketplace = root / "marketplace"
        for name, data in project(receipt, trees).items():
            path = marketplace / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(data)
        for client in args.clients:
            profile = root / client
            profile.mkdir()
            env = {
                "PATH": os.environ["PATH"], "HOME": str(profile), "XDG_CONFIG_HOME": str(profile / "xdg"),
                "CLAUDE_CONFIG_DIR": str(profile / "claude"), "CODEX_HOME": str(profile),
                "DISABLE_TELEMETRY": "1", "DISABLE_AUTOUPDATER": "1",
                "GIT_CONFIG_NOSYSTEM": "1", "GIT_TERMINAL_PROMPT": "0",
            }
            check(client, profile, marketplace, env, expected, receipt["version"])


if __name__ == "__main__":
    main()
