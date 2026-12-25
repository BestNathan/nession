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


def check_cli_sync(cli_bin, root, expected, version, trees, clients):
    """Verify `nession skills` install/status/sync/uninstall in a disposable HOME (#5700)."""
    profile = root / "cli-sync"
    profile.mkdir()
    gemini_config = profile / ".gemini" / "config"
    gemini_plugins = gemini_config / "plugins"
    agents_skills = profile / ".agents" / "skills"
    claude_config = profile / "claude"
    claude_skills = claude_config / "skills"
    for d in (gemini_plugins, agents_skills, claude_skills):
        d.mkdir(parents=True)

    # Pre-seed fake credentials, settings, and unrelated plugins/skills.
    fixtures = {
        gemini_config / "mcp_config.json": json.dumps({
            "mcpServers": {"nession": {"url": "https://example.invalid/mcp", "headers": {"Authorization": "Bearer fake-token"}}}
        }).encode(),
        gemini_config / "config.json": b'{"theme":"dark","keep":true}\n',
        gemini_plugins / "other-plugin" / "keep.txt": b"keep-agy\n",
        agents_skills / "other-skill" / "SKILL.md": b"---\nname: other-skill\ndescription: keep\n---\n",
        claude_config / "settings.json": b'{"env":{"ANTHROPIC_API_KEY":"sk-fake-keep"}}\n',
        claude_skills / "other-skill" / "SKILL.md": b"---\nname: other-skill\ndescription: keep\n---\n",
    }
    for path, data in fixtures.items():
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(data)

    env = {
        "PATH": os.environ["PATH"],
        "HOME": str(profile),
        "XDG_CONFIG_HOME": str(profile / "xdg"),
        "CLAUDE_CONFIG_DIR": str(claude_config),
        "CODEX_HOME": str(profile / "codex"),
        "DISABLE_TELEMETRY": "1",
        "DISABLE_AUTOUPDATER": "1",
        "GIT_CONFIG_NOSYSTEM": "1",
        "GIT_TERMINAL_PROMPT": "0",
        "NESSION_NO_UPDATE_CHECK": "1",
    }

    def assert_fixtures():
        for path, expected_bytes in fixtures.items():
            require(path.read_bytes() == expected_bytes, f"cli sync mutated unrelated file: {path}")

    install_report = json.loads(run([str(cli_bin), "skills", "install", "--json"], profile, env))
    require(install_report["version"] == version, f"unexpected CLI version report: {install_report}")
    require(all(t["state"] == "up_to_date" for t in install_report["targets"]), str(install_report))
    status_report = json.loads(run([str(cli_bin), "skills", "status", "--json"], profile, env))
    require(all(t["state"] == "up_to_date" for t in status_report["targets"]), str(status_report))
    assert_fixtures()

    if "agy" in clients:
        agy_plugin = gemini_plugins / "nession"
        run(["agy", "plugin", "validate", str(agy_plugin), "--json"], profile, env)
        listed = json.loads(run(["agy", "plugin", "list", "--json"], profile, env))
        matches = [p for p in listed if p["name"] == "nession"]
        require(len(matches) == 1 and matches[0]["enabled"] is True
                and matches[0]["version"] == version
                and set(matches[0]["skills"]) == expected, str(listed))
        print(f"cli-sync agy: discovered {', '.join(sorted(expected))}", flush=True)

    if "claude" in clients:
        claude_plugin = claude_skills / "nession"
        run(["claude", "plugin", "validate", str(claude_plugin)], profile, env)
        listed = json.loads(run(["claude", "plugin", "list", "--json"], profile, env))
        matches = [p for p in listed if p["id"] == "nession@skills-dir"]
        require(len(matches) == 1 and matches[0]["enabled"] is True
                and matches[0]["version"] == version, str(listed))
        details = run(["claude", "plugin", "details", "nession@skills-dir"], profile, env)
        skills = re.search(r"Skills \([0-9]+\)\s+([^\n]+)", details)
        require(skills and {name.strip() for name in skills[1].split(",")} == expected, details)
        print(f"cli-sync claude: discovered {', '.join(sorted(expected))}", flush=True)

    # Verify ~/.agents/skills mirrors the exact canonical bytes and references.
    standard_skills = {k: v for k, v in trees["standard"].items() if k.startswith("skills/")}
    check_content(standard_skills)
    for rel, expected_bytes in standard_skills.items():
        actual = (agents_skills / rel[len("skills/"):]).read_bytes()
        require(actual == expected_bytes, f"cli-sync agents byte mismatch for {rel}")
    print(f"cli-sync agents: verified {len(standard_skills)} files", flush=True)

    # Idempotent sync and clean uninstall.
    sync_report = json.loads(run([str(cli_bin), "skills", "sync", "--json"], profile, env))
    require(all(t["state"] == "up_to_date" for t in sync_report["targets"]), str(sync_report))
    uninstall_report = json.loads(run([str(cli_bin), "skills", "uninstall", "--json"], profile, env))
    require(all(t["state"] == "not_installed" for t in uninstall_report["targets"]), str(uninstall_report))
    require(not (gemini_plugins / "nession").exists(), "agy plugin directory still exists after uninstall")
    require(not (claude_skills / "nession").exists(), "claude plugin directory still exists after uninstall")
    for name in expected:
        require(not (agents_skills / name).exists(), f"agents skill {name} still exists after uninstall")
    if "agy" in clients:
        listed = json.loads(run(["agy", "plugin", "list", "--json"], profile, env))
        require(all(p["name"] != "nession" for p in listed), str(listed))
    if "claude" in clients:
        listed = json.loads(run(["claude", "plugin", "list", "--json"], profile, env))
        require(all(p["id"] != "nession@skills-dir" for p in listed), str(listed))
    assert_fixtures()
    print("cli-sync: uninstall clean and all unrelated files/credentials preserved", flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path)
    parser.add_argument("source")
    parser.add_argument("version")
    parser.add_argument("clients", nargs="+", choices=["claude", "codex", "agy"])
    parser.add_argument("--cli-bin", type=Path, default=None,
                        help="Optional path to built `nession` binary to verify `nession skills` sync in a disposable HOME.")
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
        if args.cli_bin is not None:
            check_cli_sync(args.cli_bin.resolve(), root, expected, receipt["version"], trees, args.clients)


if __name__ == "__main__":
    main()
