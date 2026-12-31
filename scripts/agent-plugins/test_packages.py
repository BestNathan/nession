"""Regression tests for the public product plugin distribution."""
import hashlib
import json
import re
import subprocess
import tempfile
import unittest
import zipfile
from unittest.mock import patch
from pathlib import Path

SCRIPT = Path(__file__).with_name("packages.py")
ROOT = SCRIPT.resolve().parents[2]


class ProductPackages(unittest.TestCase):
    def test_exact_source_build_is_repeatable_and_preserves_skill_files(self):
        source = subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=ROOT, text=True).strip()
        with tempfile.TemporaryDirectory() as temp:
            left, right = (Path(temp) / name for name in ("left", "right"))
            for output in (left, right):
                result = subprocess.run(
                    ["python3", str(SCRIPT), "build", source, str(output)],
                    cwd=ROOT, capture_output=True, text=True, check=False,
                )
                self.assertEqual(result.returncode, 0, result.stderr)
            receipt = json.loads((left / "plugin-release.json").read_text())
            self.assertEqual(receipt["source_sha"], source)
            self.assertEqual(
                {skill["root_name"] for skill in receipt["skills"]},
                {"nession", "nession-coding-agent", "nession-claude", "nession-agy", "nession-chrome"},
            )
            self.assertEqual(set(receipt["targets"]), {"standard", "claude", "agy", "skills"})
            expected_skills = None
            expected_skill_hashes = None
            expected_specs = {
                "standard": ("plugin.json", "nession", "packages/standard/nession"),
                "claude": (".claude-plugin/plugin.json", "nession", "packages/claude/nession"),
                "agy": (".antigravity-plugin/plugin.json", "nession", "packages/agy/nession"),
                "skills": ("plugin.json", "nession-skills", "packages/skills/nession-skills"),
            }
            for target, (manifest, plugin_name, expected_root) in expected_specs.items():
                asset = receipt["targets"][target]
                name = asset["archive"]
                expected_archive = f"nession-plugin{'' if target == 'standard' else '-' + target}-{receipt['version']}.zip"
                self.assertEqual(name, expected_archive)
                self.assertEqual(asset["root"], expected_root)
                self.assertEqual((left / name).read_bytes(), (right / name).read_bytes())
                self.assertEqual(hashlib.sha256((left / name).read_bytes()).hexdigest(), asset["sha256"])
                with zipfile.ZipFile(left / name) as archive:
                    self.assertEqual(json.loads(archive.read(manifest))["name"], plugin_name)
                    skills = {path: archive.read(path) for path in archive.namelist()
                              if path.startswith("skills/")}
                    skill_hashes = {path: hashlib.sha256(data).hexdigest()
                                    for path, data in sorted(skills.items())}
                    self.assertIn("skills/nession/SKILL.md", skills)
                    self.assertIn("skills/nession-coding-agent/SKILL.md", skills)
                    self.assertIn("skills/nession-claude/SKILL.md", skills)
                    self.assertIn("skills/nession-agy/SKILL.md", skills)
                    self.assertIn("skills/nession-chrome/SKILL.md", skills)
                    if expected_skills is None:
                        expected_skills = skills
                        expected_skill_hashes = skill_hashes
                    self.assertEqual(skills, expected_skills)
                    self.assertEqual(skill_hashes, expected_skill_hashes)
                    if target == "standard":
                        mcp_doc = json.loads(archive.read("mcp.json"))
                        self.assertEqual(
                            mcp_doc,
                            {
                                "$schema": "https://agent-plugins.org/schemas/1.0.0/mcp.schema.json",
                                "mcpServers": {
                                    "nession": {
                                        "type": "streamable-http",
                                        "url": "https://mcp-nession.bestnathan.top/mcp",
                                    }
                                },
                            },
                        )
                    elif target == "claude":
                        self.assertIn(".mcp.json", archive.namelist())
                        self.assertNotIn("mcp.json", archive.namelist())
                    elif target == "agy":
                        self.assertIn("mcp_config.json", archive.namelist())
                        self.assertNotIn("mcp.json", archive.namelist())
                    elif target == "skills":
                        self.assertEqual(set(archive.namelist()), {"plugin.json", *skills.keys()})
                        manifest_doc = json.loads(archive.read("plugin.json"))
                        self.assertEqual(
                            set(manifest_doc),
                            {"$schema", "name", "version", "description", "author", "homepage"},
                        )
                        from packages import verify_skills_archive
                        verify_skills_archive((left / name).read_bytes(), receipt["version"], expected_skill_hashes)

    def test_standard_mcp_validation_rejects_invalid_and_credentialed_configs(self):
        from packages import definition_json, validate_standard_mcp

        schema = definition_json("agent-plugins-1.0.0-mcp.schema.json", None)
        valid = definition_json("standard-mcp.json", None)
        validate_standard_mcp(valid, schema)

        def mutated(path, value):
            doc = json.loads(json.dumps(valid))
            cursor = doc
            for key in path[:-1]:
                cursor = cursor[key]
            if value is None:
                cursor.pop(path[-1], None)
            else:
                cursor[path[-1]] = value
            return doc

        invalid_cases = [
            # Query credentials forbidden
            mutated(("mcpServers", "nession", "url"), "https://mcp-nession.bestnathan.top/mcp?token=secret"),
            # Staging or non-production URL forbidden
            mutated(("mcpServers", "nession", "url"), "https://staging-mcp-nession.bestnathan.top/mcp"),
            mutated(("mcpServers", "nession", "url"), "http://mcp-nession.bestnathan.top/mcp"),
            # Userinfo / fragment in URL forbidden
            mutated(("mcpServers", "nession", "url"), "https://user@mcp-nession.bestnathan.top/mcp"),
            mutated(("mcpServers", "nession", "url"), "https://mcp-nession.bestnathan.top/mcp#frag"),
            # Closed Agent Plugins 1.0.0 schema rejects unknown keys like extensions/auth/authorizationUrl
            mutated(("mcpServers", "nession", "extensions"), {"com.openai": {"auth": {"type": "oauth"}}}),
            mutated(("mcpServers", "nession", "auth"), {"type": "api_key"}),
            mutated(("mcpServers", "nession", "authorizationUrl"), "https://mcp-nession.bestnathan.top/oauth/authorize"),
            # Wrong transport type
            mutated(("mcpServers", "nession", "type"), "sse"),
            # Wrong schema or embedded headers
            mutated(("$schema",), "https://example.com/other.json"),
            mutated(("mcpServers", "nession", "headers"), {"Authorization": "Bearer secret"}),
            # Multiple servers forbidden
            mutated(("mcpServers", "extra"), {"type": "streamable-http", "url": "https://example.com/mcp"}),
        ]
        for candidate in invalid_cases:
            with self.subTest(candidate=candidate):
                with self.assertRaises(ValueError):
                    validate_standard_mcp(candidate, schema)

    def test_missing_or_corrupt_archive_and_wrong_source_fail_closed(self):
        from packages import build, verify

        source = subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=ROOT, text=True).strip()
        with tempfile.TemporaryDirectory() as temp:
            output = Path(temp) / "release"
            build(source, output, False)
            receipt = json.loads((output / "plugin-release.json").read_text())
            version = receipt["version"]
            with self.assertRaisesRegex(ValueError, "receipt identity"):
                verify(output, "0" * 40, version)
            with self.assertRaisesRegex(ValueError, "receipt identity"):
                verify(output, source, "0.0.0")
            target = output / receipt["targets"]["standard"]["archive"]
            data = target.read_bytes()
            target.write_bytes(data[:-1] + bytes([data[-1] ^ 1]))
            with self.assertRaisesRegex(ValueError, "digest mismatch"):
                verify(output, source, version)
            target.unlink()
            with self.assertRaisesRegex(ValueError, "missing or invalid"):
                verify(output, source, version)
            # Restore standard and verify missing/corrupt skills archive also fails closed.
            target.write_bytes(data)
            skills_target = output / receipt["targets"]["skills"]["archive"]
            skills_data = skills_target.read_bytes()
            skills_target.write_bytes(skills_data[:-1] + bytes([skills_data[-1] ^ 1]))
            with self.assertRaisesRegex(ValueError, "digest mismatch"):
                verify(output, source, version)
            skills_target.unlink()
            with self.assertRaisesRegex(ValueError, "missing or invalid"):
                verify(output, source, version)
            # A 3-target receipt fails closed for a new candidate.
            three_target = {**receipt, "targets": {k: v for k, v in receipt["targets"].items() if k != "skills"}}
            (output / "plugin-release.json").write_bytes(json.dumps(three_target).encode())
            with self.assertRaisesRegex(ValueError, "target set"):
                verify(output, source, version)

    def test_skill_parity_and_missing_or_altered_skill_rejected(self):
        import packages
        from packages import EXPECTED_SKILL_ROOTS, digest, json_bytes, unpack, verify_skills_archive, zip_bytes

        source = subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=ROOT, text=True).strip()
        real_check_output = subprocess.check_output
        export_calls = []

        def counting_check_output(cmd, *args, **kwargs):
            if isinstance(cmd, list) and "export_product_skills" in cmd:
                export_calls.append(cmd)
            return real_check_output(cmd, *args, **kwargs)

        with tempfile.TemporaryDirectory() as temp:
            output = Path(temp) / "release"
            with patch.object(packages.subprocess, "check_output", side_effect=counting_check_output):
                packages.build(source, output, False)
            self.assertEqual(len(export_calls), 1)
            receipt = json.loads((output / "plugin-release.json").read_text())
            version = receipt["version"]
            skills_path = output / receipt["targets"]["skills"]["archive"]
            valid_tree = unpack(skills_path.read_bytes(), target="skills")
            canonical_hashes = {k: digest(v) for k, v in sorted(valid_tree.items()) if k.startswith("skills/")}
            self.assertEqual({k.split("/")[1] for k in canonical_hashes}, set(EXPECTED_SKILL_ROOTS))
            verify_skills_archive(skills_path.read_bytes(), version, canonical_hashes)

            # Missing Skill root rejected
            missing_tree = {k: v for k, v in valid_tree.items() if not k.startswith("skills/nession-chrome/")}
            with self.assertRaises(ValueError):
                verify_skills_archive(zip_bytes(missing_tree), version, canonical_hashes)

            # Single-byte Skill mutation rejected
            altered_tree = dict(valid_tree)
            altered_tree["skills/nession/SKILL.md"] += b"\n"
            with self.assertRaisesRegex(ValueError, "Skill digests differ"):
                verify_skills_archive(zip_bytes(altered_tree), version, canonical_hashes)

            # Extra unapproved Skill file rejected
            extra_tree = dict(valid_tree)
            extra_tree["skills/nession/references/extra-injected.md"] = b"# Extra\n"
            with self.assertRaisesRegex(ValueError, "Skill digests differ"):
                verify_skills_archive(zip_bytes(extra_tree), version, canonical_hashes)

    def test_skills_archive_negative_fixtures_and_manifest_validation(self):
        import io
        import stat
        import zipfile as zf
        from packages import (
            EXPECTED_SKILL_ROOTS, SCHEMA, digest, json_bytes,
            validate_skills_manifest, verify_skills_archive, zip_bytes,
        )

        version = "1.2.3"
        base_manifest = {
            "$schema": SCHEMA,
            "name": "nession-skills",
            "version": version,
            "description": "Use Nession product Skills without bundled MCP or App configuration.",
            "author": {"name": "Nession"},
            "homepage": "https://github.com/BestNathan/nession",
        }
        base_skills = {
            f"skills/{root}/SKILL.md": (
                f"# {root}\nUse your configured Nession MCP endpoint to call `list_agents`.\n".encode()
            )
            for root in EXPECTED_SKILL_ROOTS
        }
        base_tree = {"plugin.json": json_bytes(base_manifest), **base_skills}
        canonical_hashes = {k: digest(v) for k, v in sorted(base_tree.items()) if k.startswith("skills/")}
        # Positive counterexample: ordinary MCP prose in canonical Skill markdown is allowed.
        verify_skills_archive(zip_bytes(base_tree), version, canonical_hashes)

        # Injected root/nested/hidden files, enclosing directory, hooks, scripts, unsafe paths.
        bad_injected_files = [
            ("root mcp.json", "mcp.json", b"{}"),
            ("root .mcp.json", ".mcp.json", b"{}"),
            ("root mcp_config.json", "mcp_config.json", b"{}"),
            ("root .app.json", ".app.json", b"{}"),
            ("root app.json", "app.json", b"{}"),
            ("nested .mcp.json", "skills/.mcp.json", b"{}"),
            ("nested .app.json", "skills/nession/.app.json", b"{}"),
            ("claude plugin manifest", ".claude-plugin/plugin.json", b"{}"),
            ("agy plugin manifest", ".antigravity-plugin/plugin.json", b"{}"),
            ("hidden config", ".hidden/config.json", b"{}"),
            ("enclosing directory", "nession-skills/plugin.json", b"{}"),
            ("hooks payload", "hooks/hooks.json", b"{}"),
            ("executable script", "skills/nession/run.sh", b"#!/bin/sh\necho hi\n"),
            ("path traversal", "skills/nession/../escape.md", b"# escape\n"),
            ("AGENTS.md", "skills/nession/AGENTS.md", b"# agents\n"),
            ("case collision", "skills/nession/skill.md", b"# dup\n"),
        ]
        for label, bad_path, payload in bad_injected_files:
            with self.subTest(case=label):
                tree = {**base_tree, bad_path: payload}
                with self.assertRaises(ValueError):
                    verify_skills_archive(zip_bytes(tree), version)

        # Executable file mode (0o755) must be rejected.
        for exec_path in ("plugin.json", "skills/nession/SKILL.md"):
            with self.subTest(exec_mode=exec_path):
                buf = io.BytesIO()
                with zf.ZipFile(buf, "w", compression=zf.ZIP_STORED) as archive:
                    for path, data in sorted(base_tree.items()):
                        entry = zf.ZipInfo(path, date_time=(1980, 1, 1, 0, 0, 0))
                        entry.create_system = 3
                        mode = 0o755 if path == exec_path else 0o644
                        entry.external_attr = (stat.S_IFREG | mode) << 16
                        archive.writestr(entry, data)
                with self.assertRaises(ValueError):
                    verify_skills_archive(buf.getvalue(), version)

        # Manifest negative fixtures.
        schema = json.loads((ROOT / "plugins/product/nession/agent-plugins-1.0.0.schema.json").read_text())
        invalid_manifests = [
            ("extensions", {**base_manifest, "extensions": {"com.openai": {"app": "x"}}}),
            ("userConfig", {**base_manifest, "userConfig": {"token": {"type": "string"}}}),
            ("mcpServers", {**base_manifest, "mcpServers": {"nession": {}}}),
            ("mcp key", {**base_manifest, "mcp": {}}),
            ("apps key", {**base_manifest, "apps": []}),
            ("app key", {**base_manifest, "app": {}}),
            ("hooks key", {**base_manifest, "hooks": {}}),
            ("dependencies key", {**base_manifest, "dependencies": {}}),
            ("wrong name", {**base_manifest, "name": "nession"}),
            ("wrong schema", {**base_manifest, "$schema": "https://example.com/other.json"}),
            ("empty description", {**base_manifest, "description": "  "}),
            ("extra author key", {**base_manifest, "author": {"name": "Nession", "email": "x@example.com"}}),
            ("embedded secret", {**base_manifest, "description": "ghp_" + "A" * 36}),
            ("production endpoint", {**base_manifest, "description": "https://mcp-nession.bestnathan.top/mcp"}),
            ("staging endpoint", {**base_manifest, "description": "staging-mcp-nession.example"}),
            ("app id binding", {**base_manifest, "description": "app_id=12345"}),
        ]
        for label, bad_manifest in invalid_manifests:
            with self.subTest(manifest=label):
                with self.assertRaises(ValueError):
                    validate_skills_manifest(bad_manifest, schema, version)
                bad_tree = {**base_tree, "plugin.json": json_bytes(bad_manifest)}
                with self.assertRaises(ValueError):
                    verify_skills_archive(zip_bytes(bad_tree), version)

    def test_historical_three_target_receipt_and_projection_remain_verifiable(self):
        import distribution
        import packages
        import release
        from packages import EXPECTED_SKILL_ROOTS, HISTORICAL_TARGETS, digest, json_bytes, tree_hashes, zip_bytes

        hist_sha = "a" * 40
        version = "1.6.0"
        hist_codex_market = {
            "name": "nession-plugins",
            "interface": {"displayName": "Nession Plugins"},
            "plugins": [{
                "name": "nession", "category": "Productivity",
                "source": {"source": "local", "path": "./packages/standard/nession"},
                "policy": {"installation": "AVAILABLE", "authentication": "ON_INSTALL"},
            }],
        }
        hist_claude_market = json.loads((ROOT / "plugins/product/nession/claude-marketplace.json").read_text())
        real_has_definition = packages.has_definition
        real_definition_json = packages.definition_json
        real_definition = packages.definition

        def fake_has_definition(name, source):
            if source == hist_sha:
                if name == packages.SKILLS_METADATA_FILE:
                    return False
                return (ROOT / "plugins/product/nession" / name).is_file()
            return real_has_definition(name, source)

        def fake_definition_json(name, source):
            if source == hist_sha:
                if name == "codex-marketplace.json":
                    return hist_codex_market
                if name == "claude-marketplace.json":
                    return hist_claude_market
                return real_definition_json(name, None)
            return real_definition_json(name, source)

        def fake_definition(name, source=None):
            if source == hist_sha:
                if name == "codex-marketplace.json":
                    return json_bytes(hist_codex_market)
                if name == "claude-marketplace.json":
                    return json_bytes(hist_claude_market)
                return real_definition(name, None)
            return real_definition(name, source)

        with patch.object(packages, "has_definition", side_effect=fake_has_definition), \
             patch.object(packages, "definition_json", side_effect=fake_definition_json), \
             patch.object(packages, "definition", side_effect=fake_definition), \
             patch.object(distribution, "definition_json", side_effect=fake_definition_json), \
             patch.object(distribution, "definition", side_effect=fake_definition):
            with tempfile.TemporaryDirectory() as temp:
                folder = Path(temp)
                skill_files = {
                    f"skills/{root}/SKILL.md": f"# {root}\nHistorical Skill.\n".encode()
                    for root in EXPECTED_SKILL_ROOTS
                }
                skills_receipt = []
                for root in EXPECTED_SKILL_ROOTS:
                    path = f"skills/{root}/SKILL.md"
                    data = skill_files[path]
                    skills_receipt.append({
                        "owner_id": f"owner-{root}",
                        "owner_version": version,
                        "root_name": root,
                        "content_digest": f"sha256:{digest(data)}",
                        "files": {path: digest(data)},
                    })
                receipt = {"schema": 1, "source_sha": hist_sha, "version": version, "skills": skills_receipt, "targets": {}}
                for target in HISTORICAL_TARGETS:
                    tree = {**skill_files, **packages.configuration(target, version, hist_sha)}
                    name = packages.archive_name(target, version)
                    data = zip_bytes(tree)
                    (folder / name).write_bytes(data)
                    receipt["targets"][target] = {
                        "archive": name, "sha256": digest(data), "size": len(data),
                        "root": packages.distribution_root(target),
                        "tree_sha256": digest(json_bytes(tree_hashes(tree))),
                    }
                (folder / packages.RECEIPT).write_bytes(json_bytes(receipt))
                verified_receipt, verified_targets = packages.verify(
                    folder, hist_sha, version, original_definitions=True,
                )
                self.assertEqual(set(verified_targets), set(HISTORICAL_TARGETS))
                projected = distribution.project(verified_receipt, verified_targets, original_definitions=True)
                self.assertNotIn("packages/skills/nession-skills/plugin.json", projected)
                market = json.loads(projected[".agents/plugins/marketplace.json"])
                self.assertEqual([p["name"] for p in market["plugins"]], ["nession"])

                # Also prove release.fetch_published accepts the exact historical 3-target release.
                expected_all, plugins = release.expected_names(version, verified_receipt, chrome=False)
                hashes = {}
                for name in sorted(expected_all):
                    path = folder / name
                    if not path.exists():
                        path.write_bytes(name.encode())
                    hashes[name] = release.file_digest(path)
                (folder / release.CHECKSUMS).write_bytes(release.checksum_bytes(hashes))
                remote = {
                    "tag_name": f"v{version}", "draft": False, "prerelease": False,
                    "assets": [
                        {
                            "name": name, "state": "uploaded",
                            "size": (folder / name).stat().st_size,
                            "digest": f"sha256:{release.file_digest(folder / name)}",
                        }
                        for name in list(hashes) + [release.CHECKSUMS]
                    ],
                }
                readback = Path(temp) / "readback"
                readback.mkdir()

                def fake_gh(token, *command, **kwargs):
                    name = command[command.index("--pattern") + 1]
                    dest = Path(command[command.index("--dir") + 1])
                    (dest / name).write_bytes((folder / name).read_bytes())
                    return subprocess.CompletedProcess(command, 0, "", "")

                with patch.object(release, "source_tag"), \
                     patch.object(release, "load_release", return_value=remote), \
                     patch.object(release, "git", return_value=""), \
                     patch.object(release, "gh", side_effect=fake_gh):
                    fetched_receipt, fetched_targets = release.fetch_published("reader", hist_sha, version, readback)
                self.assertEqual(fetched_receipt, verified_receipt)
                self.assertEqual(set(fetched_targets), set(HISTORICAL_TARGETS))

    def test_marketplace_validation_rejects_missing_standard_or_skills_entry(self):
        import distribution
        import packages

        source = subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=ROOT, text=True).strip()
        with tempfile.TemporaryDirectory() as temp:
            out = Path(temp) / "release"
            packages.build(source, out, False)
            receipt, targets = packages.verify(out, source, json.loads((out / "plugin-release.json").read_text())["version"])
            projected = distribution.project(receipt, targets)
            self.assertIn("packages/skills/nession-skills/plugin.json", projected)
            codex_market = json.loads(projected[".agents/plugins/marketplace.json"])
            self.assertEqual(
                [(p["name"], p["source"]) for p in codex_market["plugins"]],
                [
                    ("nession", {"source": "local", "path": "./packages/standard/nession"}),
                    ("nession-skills", {"source": "local", "path": "./packages/skills/nession-skills"}),
                ],
            )
            claude_market = json.loads(projected[".claude-plugin/marketplace.json"])
            self.assertEqual(
                [(p["name"], p["source"]) for p in claude_market["plugins"]],
                [("nession", "./packages/claude/nession")],
            )
            real_def_json = distribution.definition_json
            for drop_name in ("nession", "nession-skills"):
                mutated = {
                    **codex_market,
                    "plugins": [p for p in codex_market["plugins"] if p["name"] != drop_name],
                }
                with patch.object(
                    distribution, "definition_json",
                    side_effect=lambda name, src, m=mutated: m if name == "codex-marketplace.json" else real_def_json(name, src),
                ):
                    with self.assertRaises(ValueError):
                        distribution.project(receipt, targets)

    def test_release_checksums_cover_the_explicit_asset_set(self):
        from release import checksum_bytes

        self.assertEqual(checksum_bytes({"b": "B", "a": "A"}), b"A  a\nB  b\n")

    def test_unsafe_zip_names_and_payloads_are_rejected(self):
        from packages import check_content, unpack, zip_bytes

        for paths in [
            {"skills/nession/../escape.md": b"x"},
            {"skills/nession/A.md": b"x", "skills/nession/a.md": b"y"},
            {"skills/nession/.hidden.md": b"x"},
            {"skills/nession/AGENTS.md": b"x"},
            {"hooks/hooks.json": b"{}"},
            {"skills/nession/test.md": b"-----BEGIN " + b"PRIVATE KEY-----"},
        ]:
            with self.subTest(paths=list(paths)):
                with self.assertRaises(ValueError):
                    unpack(zip_bytes(paths))
        check_content({"skills/nession/SKILL.md": b"approved"})

    def test_product_skill_content_boundaries_accept_sop_and_reject_source_leakage(self):
        from packages import check_content

        # Positive fixture: legitimate config paths, CLI commands, ports, public
        # release installer URL, and resolvable intra/cross-skill links.
        valid_tree = {
            "skills/nession/SKILL.md": (
                b"# Nession\n"
                b"Config: `~/.nession/agent-config.toml`, `/etc/nession/mcp.toml`, `mcp.toml`.\n"
                b"Listen: `127.0.0.1:8080`, `0.0.0.0:9090`.\n"
                b"Install: `curl -fsSL https://github.com/BestNathan/nession/releases/latest/download/install.sh | sh`\n"
                b"See [session](references/session.md).\n"
            ),
            "skills/nession/references/session.md": b"# Session\nClean SOP.\n",
            "skills/nession-coding-agent/SKILL.md": (
                b"# Coding Agents\n"
                b"See `nession` (`skill://nession/references/session.md`).\n"
            ),
        }
        check_content(valid_tree)

        # Negative fixtures: internal source paths, line refs, issue/PR refs,
        # manual provenance prose, dev skill leakage, and broken links.
        invalid_payloads = [
            ("internal crate path", b"See crates/nession-mcp/src/tools/mod.rs for details."),
            ("rust source file", b"Implemented in skill_assets.rs."),
            ("line reference", b"Verified at Cargo.toml:23."),
            ("issue number", b"Added in #4825."),
            ("pr number", b"See PR #5627."),
            ("provenance section", b"## Provenance and version scope\nVerified against workspace version 1.2.0."),
            ("worktree mention", b"Verified in worktree feat-4579."),
            ("dev skill path", b"Do not read .claude/skills or .agents/skills."),
            ("unresolved relative link", b"See [missing](references/missing.md)."),
            ("escaped relative link", b"See [escape](../../README.md)."),
            ("unresolved skill uri", b"See `skill://nession/references/nonexistent.md`."),
        ]
        for label, payload in invalid_payloads:
            with self.subTest(label=label):
                with self.assertRaises(ValueError):
                    check_content({"skills/nession/SKILL.md": payload})

    def test_distribution_routes_only_qualified_pushes_and_exact_release_retries(self):
        workflow = (ROOT / ".github/workflows/release-production.yml").read_text()
        job = re.search(r"(?ms)^  distribute-agent-plugins:\n(.*?)(?=^  # Mirror)", workflow)[1]
        self.assertIn("    needs: [version-check, create-release]\n", job)
        self.assertNotRegex(job, r"(?m)^    environment:")
        self.assertIn("          owner: BestNathan\n          repositories: nession\n"
                      "          permission-contents: write\n", job)
        self.assertIn("      contents: read\n", job)
        self.assertIn("          persist-credentials: false\n", job)
        ordered = [job.index(step) for step in (
            "release.py readback", "publisher_policy.py verify", "id: writer", "release.py distribute",
        )]
        self.assertEqual(ordered, sorted(ordered))
        condition = re.search(r"(?ms)^    if: >-\n(.*?)(?=^    runs-on:)", job)[1]
        # Execute the checked-in expression with canonical GitHub event strings.
        # This condition uses the JS-compatible expression subset.
        subprocess.run(["node", "-e", """
            const assert = require('node:assert/strict');
            const condition = new Function('github', 'needs', 'inputs', 'cancelled',
              'return ' + process.argv[1].trim().replaceAll('version-check', 'version_check')
                                          .replaceAll('create-release', 'create_release'));
            const push = {repository: 'BestNathan/nession', ref: 'refs/heads/main', event_name: 'push'};
            const retry = {...push, event_name: 'workflow_dispatch', actor: 'BestNathan'};
            const blank = {plugin_version: '', plugin_source: ''};
            const exact = {plugin_version: '1.2.3', plugin_source: '1'.repeat(40)};
            const eligible = (github, release, changed, inputs = blank, stopped = false,
                              versionCheck = 'success', macosRecovery = 'false') =>
              condition(github, {version_check: {result: versionCheck, outputs: {version_changed: changed, macos_recovery: macosRecovery}},
                        create_release: {result: release}}, inputs, () => stopped);
            assert.equal(eligible(push, 'success', 'true'), true);
            for (const result of ['failure', 'cancelled', 'skipped'])
              assert.equal(eligible(push, result, 'true'), false, result);
            assert.equal(eligible(push, 'success', 'true', blank, true), false);
            assert.equal(eligible(push, 'success', 'false'), false);
            assert.equal(eligible({...push, event_name: 'pull_request'}, 'success', 'true'), false);
            assert.equal(eligible({...push, ref: 'refs/heads/staging'}, 'success', 'true'), false);
            assert.equal(eligible({...push, repository: 'fork/nession'}, 'success', 'true'), false);
            assert.equal(eligible(retry, 'success', 'false', blank, false, 'success', 'true'), true);
            assert.equal(eligible(retry, 'skipped', 'false', blank, false, 'success', 'true'), false);
            assert.equal(eligible(retry, 'failure', 'false', blank, false, 'success', 'true'), false);
            assert.equal(eligible({...retry, actor: 'other'}, 'success', 'false', blank, false, 'success', 'true'), false);
            assert.equal(eligible(retry, 'skipped', 'false', exact), true);
            assert.equal(eligible(retry, 'skipped', 'false', exact, false, 'failure'), false);
            assert.equal(eligible(retry, 'failure', 'false', exact), false);
            assert.equal(eligible(retry, 'skipped', 'false', blank), false);
            assert.equal(eligible(retry, 'skipped', 'false', {...exact, plugin_source: ''}), false);
            assert.equal(eligible(retry, 'skipped', 'false', {...exact, plugin_version: ''}), false);
            assert.equal(eligible({...retry, actor: 'other'}, 'skipped', 'false', exact), false);
            assert.equal(eligible({...retry, ref: 'refs/heads/orphan'}, 'skipped', 'false', exact), false);
        """, condition], check=True)

    def test_release_main_allows_owner_recovery_create_only_and_keeps_reserve_push_only(self):
        import release

        head = subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=ROOT, text=True).strip()
        ancestor = subprocess.check_output(["git", "rev-parse", "HEAD~1"], cwd=ROOT, text=True).strip()
        base_env = {
            "GITHUB_REPOSITORY": release.REPO,
            "GITHUB_REF": "refs/heads/main",
            "GITHUB_SHA": head,
            "GH_TOKEN": "reader",
        }

        # reserve refuses workflow_dispatch
        with patch.dict("os.environ", {**base_env, "GITHUB_EVENT_NAME": "workflow_dispatch", "GITHUB_ACTOR": "BestNathan"}, clear=True), \
             patch("sys.argv", ["release.py", "reserve", ancestor, "1.6.0"]), \
             self.assertRaisesRegex(ValueError, "trusted push"):
            release.main()

        # create accepts owner-authorized workflow_dispatch for an ancestor SHA
        with patch.dict("os.environ", {**base_env, "GITHUB_EVENT_NAME": "workflow_dispatch", "GITHUB_ACTOR": "BestNathan"}, clear=True), \
             patch("sys.argv", ["release.py", "create", ancestor, "1.6.0", "--assets", "/tmp/a", "--checksums", "/tmp/c"]), \
             patch.object(release, "create_release") as create_mock:
            release.main()
            create_mock.assert_called_once_with(Path("/tmp/a"), Path("/tmp/c"), ancestor, "1.6.0", "reader", "reader")

        # create refuses workflow_dispatch from non-owner
        with patch.dict("os.environ", {**base_env, "GITHUB_EVENT_NAME": "workflow_dispatch", "GITHUB_ACTOR": "other"}, clear=True), \
             patch("sys.argv", ["release.py", "create", ancestor, "1.6.0", "--assets", "/tmp/a", "--checksums", "/tmp/c"]), \
             self.assertRaisesRegex(ValueError, "repository owner"):
            release.main()

        # create refuses workflow_dispatch for non-ancestor SHA
        with patch.dict("os.environ", {**base_env, "GITHUB_EVENT_NAME": "workflow_dispatch", "GITHUB_ACTOR": "BestNathan"}, clear=True), \
             patch("sys.argv", ["release.py", "create", "0" * 40, "1.6.0", "--assets", "/tmp/a", "--checksums", "/tmp/c"]), \
             self.assertRaises(subprocess.CalledProcessError):
            release.main()

        # create refuses unexpected events
        with patch.dict("os.environ", {**base_env, "GITHUB_EVENT_NAME": "pull_request", "GITHUB_ACTOR": "BestNathan"}, clear=True), \
             patch("sys.argv", ["release.py", "create", head, "1.6.0", "--assets", "/tmp/a", "--checksums", "/tmp/c"]), \
             self.assertRaisesRegex(ValueError, "trusted push"):
            release.main()

    def test_release_asset_metadata_must_have_positive_size(self):
        from release import check_remote_assets

        asset = {"name": "nession.tar.gz", "state": "uploaded", "digest": "sha256:hash", "size": 0}
        hashes = {"nession.tar.gz": "hash"}
        with self.assertRaisesRegex(ValueError, "remote release asset differs"):
            check_remote_assets({"assets": [asset]}, hashes, None)
        check_remote_assets({"assets": [{**asset, "size": 100}]}, hashes, None)

    def test_distribution_summary_records_verified_release_and_refs(self):
        from release import distribution_summary

        source, commit = "1" * 40, "2" * 40
        with tempfile.TemporaryDirectory() as temp:
            path = Path(temp) / "summary"
            with patch.dict("os.environ", {"GITHUB_STEP_SUMMARY": str(path)}):
                distribution_summary(source, "1.2.3", commit)
            summary = path.read_text()
            for value in (source, commit, "releases/tag/v1.2.3", "plugins/v1.2.3",
                          "Verified", "plugin_version", "plugin_source"):
                self.assertIn(value, summary)

    def test_publisher_requires_independently_visible_branch_and_tag_policies(self):
        from publisher_policy import RULES, check, verify_revision

        app_id = 100
        listing = []
        details = {}
        for rule_id, (name, (target, reference, types, writer)) in enumerate(RULES.items(), 1):
            listing.append({"id": rule_id, "name": name})
            details[rule_id] = {
                "id": rule_id, "name": name, "updated_at": "2026-12-05T01:00:00.000Z",
                "source_type": "Repository", "target": target, "enforcement": "active",
                "conditions": {"ref_name": {"include": [reference], "exclude": []}},
                "rules": [{"type": kind} for kind in types],
                "bypass_actors": [{"actor_id": app_id, "actor_type": "Integration",
                                  "bypass_mode": "always"}] if writer else [],
            }
        revision = check(listing, details, app_id)
        with self.assertRaisesRegex(ValueError, "expected one active"):
            check(listing[:-1], details, app_id)
        with self.assertRaisesRegex(ValueError, "unverified bypass"):
            check(listing, details, app_id + 1)
        del details[1]["bypass_actors"]
        with self.assertRaisesRegex(ValueError, "unverified bypass"):
            check(listing, details, app_id)
        for rule in details.values():
            rule.pop("bypass_actors", None)
            rule["updated_at"] = "2026-12-05T09:00:00.000+08:00"
        verify_revision(listing, details, app_id, revision)
        with self.assertRaisesRegex(ValueError, "approved plugin ruleset revision"):
            verify_revision(listing, details, app_id + 1, revision)
        details[1]["updated_at"] = "2026-12-05T01:00:01.000Z"
        with self.assertRaisesRegex(ValueError, "approved plugin ruleset revision"):
            verify_revision(listing, details, app_id, revision)

    def test_release_retry_completes_the_exact_draft_and_refuses_changed_assets(self):
        import release
        from packages import build, digest, verify

        source = subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=ROOT, text=True).strip()
        with tempfile.TemporaryDirectory() as temp:
            directory = Path(temp) / "assets"
            checksums = Path(temp) / "checksums"
            checksums.mkdir()
            build(source, directory, False)
            version = json.loads((directory / "plugin-release.json").read_text())["version"]
            receipt, _ = verify(directory, source, version)
            names, plugins = release.expected_names(version, receipt)
            import chrome_bundle
            dist = Path(temp) / "dist"
            dist.mkdir()
            manifest = json.loads((chrome_bundle.EXTENSION / "manifest.json").read_text())
            identity = json.loads((ROOT / "crates/nession-chrome-bridge/assets/identities.json").read_text())
            ext_version = chrome_bundle.mv3_extension_version(version)
            manifest.update(key=identity["release"]["public_key"], version=ext_version)
            for name in chrome_bundle.FILES:
                (dist / name).write_text(json.dumps(manifest) if name == "manifest.json" else name)
            chrome_bundle.pack(directory, dist, source, version)
            chrome_receipt = json.loads((directory / chrome_bundle.RECEIPT).read_text())
            self.assertEqual(chrome_receipt["extension_version"], ext_version)
            self.assertNotEqual(chrome_receipt["extension_version"], "0.1.0")
            native = {}
            for name in sorted(names - plugins):
                data = name.encode()
                (directory / name).write_bytes(data)
                if name.endswith(".tar.gz"):
                    native[name] = digest(data)
            (checksums / "checksums-fixture.txt").write_bytes(release.checksum_bytes(native))
            first = sorted(plugins)[0]
            remote = {"tag_name": f"v{version}", "draft": True, "prerelease": False, "assets": []}

            def uploaded(name):
                path = directory / name
                return {"name": name, "state": "uploaded", "size": path.stat().st_size,
                        "digest": f"sha256:{release.file_digest(path)}"}

            def gh_fixture(token, *command, **kwargs):
                if command[:2] == ("release", "download"):
                    self.assertEqual(token, "reader")
                    self.assertEqual(command[2], f"v{version}")
                    name = command[command.index("--pattern") + 1]
                    dest = Path(command[command.index("--dir") + 1])
                    (dest / name).write_bytes((directory / name).read_bytes())
                    return subprocess.CompletedProcess(command, 0, "", "")
                self.assertEqual(token, "writer")
                if command[:2] == ("release", "view"):
                    return subprocess.CompletedProcess(command, 0, '{"databaseId":1}', "")
                if command[:2] == ("release", "upload"):
                    paths = command[5:]
                    self.assertNotIn(first, {Path(path).name for path in paths})
                    remote["assets"].extend(uploaded(Path(path).name) for path in paths)
                elif command[:2] == ("release", "edit"):
                    self.assertEqual({asset["name"] for asset in remote["assets"]},
                                     names | {"checksums.txt"})
                    remote["draft"] = False
                else:
                    self.fail(f"unexpected GitHub write: {command}")
                return subprocess.CompletedProcess(command, 0, "", "")

            def api_fixture(token, path):
                self.assertIn(token, {"writer", "reader"})
                if path == "releases/1" or (path == f"releases/tags/v{version}" and not remote["draft"]):
                    return remote
                return None

            remote["assets"].append(uploaded(first))
            with patch.object(release, "api", side_effect=api_fixture), \
                 patch.object(release, "gh", side_effect=gh_fixture), \
                 patch.object(release, "source_tag") as tag:
                release.create_release(directory, checksums, source, version, "writer", "reader")
                self.assertFalse(remote["draft"])
                tag.assert_any_call("reader", source, version)
                readback = Path(temp) / "readback"
                readback.mkdir()
                observed, _ = release.fetch_published("reader", source, version, readback)
                self.assertEqual(observed, receipt)
                native_asset = next(asset for asset in remote["assets"] if asset["name"].endswith(".tar.gz"))
                native_asset["digest"] = "sha256:" + "0" * 64
                with self.assertRaisesRegex(ValueError, "remote release asset differs"):
                    release.fetch_published("reader", source, version, readback)
                native_asset.update(uploaded(native_asset["name"]))
                (directory / "checksums.txt").unlink()
                release.create_release(directory, checksums, source, version, "writer", "reader")
                (directory / "checksums.txt").unlink()
                remote["assets"][0]["digest"] = "sha256:" + "0" * 64
                with self.assertRaisesRegex(ValueError, "remote release asset differs"):
                    release.create_release(directory, checksums, source, version, "writer", "reader")

    def test_projection_is_append_only_and_idempotent(self):
        from distribution import publish, project
        from packages import build, verify

        source = subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=ROOT, text=True).strip()
        with tempfile.TemporaryDirectory() as temp:
            temp = Path(temp)
            remote = temp / "remote.git"
            subprocess.run(["git", "init", "--bare", "-q", remote], check=True)
            build(source, temp / "release", False)
            receipt = json.loads((temp / "release" / "plugin-release.json").read_text())
            receipt, targets = verify(temp / "release", source, receipt["version"])
            version = tuple(map(int, receipt["version"].split(".")))
            following = f"{version[0]}.{version[1]}.{version[2] + 1}"
            old_files = project(receipt, targets)
            hook = remote / "hooks/pre-receive"
            hook.write_text("#!/bin/sh\nexit 1\n")
            hook.chmod(0o755)
            with self.assertRaises(subprocess.CalledProcessError):
                publish(str(remote), str(remote), old_files)
            self.assertEqual(subprocess.check_output(["git", "ls-remote", str(remote)]), b"")
            hook.unlink()
            old = publish(str(remote), str(remote), old_files)
            from packages import distribution_root
            for target, tree in targets.items():
                root = distribution_root(target)
                for path, data in tree.items():
                    obtained = subprocess.check_output([
                        "git", "-C", remote, "show",
                        f"plugins/v{receipt['version']}:{root}/{path}",
                    ])
                    self.assertEqual(obtained, data)
            self.assertEqual(publish(str(remote), str(remote), old_files), old)
            current_files = project({**receipt, "version": following}, targets)
            current = publish(str(remote), str(remote), current_files)
            self.assertNotEqual(old, current)
            self.assertEqual(
                subprocess.check_output(["git", "-C", remote, "rev-parse", "plugins^"], text=True).strip(), old,
            )
            self.assertEqual(publish(str(remote), str(remote), old_files), old)
            with self.assertRaisesRegex(ValueError, "backwards"):
                publish(str(remote), str(remote), project({**receipt, "version": "0.0.0"}, targets))
            with self.assertRaisesRegex(ValueError, "conflict"):
                publish(str(remote), str(remote), {**current_files, "README.md": b"wrong"})

    def test_chrome_bundle_enforces_release_aligned_mv3_version(self):
        import chrome_bundle

        source = subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=ROOT, text=True).strip()
        self.assertEqual(chrome_bundle.mv3_extension_version("1.9.0"), "1.9.0")
        self.assertEqual(chrome_bundle.mv3_extension_version("1.9.0-rc.1"), "1.9.0")
        for bad in ["0.1", "1.9.0.1", "1.70000.0", "not-a-version"]:
            with self.assertRaises(ValueError):
                chrome_bundle.mv3_extension_version(bad)

        identity = json.loads((ROOT / "crates/nession-chrome-bridge/assets/identities.json").read_text())
        manifest = json.loads((chrome_bundle.EXTENSION / "manifest.json").read_text())
        with tempfile.TemporaryDirectory() as temp:
            directory = Path(temp) / "assets"
            dist = Path(temp) / "dist"
            dist.mkdir()
            # Valid release-aligned manifest succeeds.
            good_manifest = {**manifest, "key": identity["release"]["public_key"], "version": "1.9.0"}
            for name in chrome_bundle.FILES:
                (dist / name).write_text(json.dumps(good_manifest) if name == "manifest.json" else name)
            chrome_bundle.pack(directory, dist, source, "1.9.0")
            chrome_bundle.verify(directory, source, "1.9.0")
            receipt = json.loads((directory / chrome_bundle.RECEIPT).read_text())
            self.assertEqual(receipt["extension_version"], "1.9.0")
            self.assertEqual(receipt["compatible_nession"], "1.9.0")

            # Hardcoded 0.1.0 manifest must be rejected for release 1.9.0.
            bad_manifest = {**manifest, "key": identity["release"]["public_key"], "version": "0.1.0"}
            (dist / "manifest.json").write_text(json.dumps(bad_manifest))
            with self.assertRaisesRegex(ValueError, "wrong Chrome release identity"):
                chrome_bundle.pack(Path(temp) / "bad", dist, source, "1.9.0")


if __name__ == "__main__":
    unittest.main()
