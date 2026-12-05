"""Regression tests for the public product plugin distribution."""
import hashlib
import json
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
                {"nession", "nession-claude", "nession-agy"},
            )
            self.assertEqual(set(receipt["targets"]), {"standard", "claude", "agy"})
            expected_skills = None
            for target, manifest in {
                "standard": "plugin.json",
                "claude": ".claude-plugin/plugin.json",
                "agy": ".antigravity-plugin/plugin.json",
            }.items():
                asset = receipt["targets"][target]
                name = asset["archive"]
                self.assertEqual((left / name).read_bytes(), (right / name).read_bytes())
                self.assertEqual(hashlib.sha256((left / name).read_bytes()).hexdigest(), asset["sha256"])
                with zipfile.ZipFile(left / name) as archive:
                    self.assertEqual(json.loads(archive.read(manifest))["name"], "nession")
                    skills = {name: archive.read(name) for name in archive.namelist()
                              if name.startswith("skills/")}
                    self.assertIn("skills/nession/SKILL.md", skills)
                    self.assertIn("skills/nession-claude/SKILL.md", skills)
                    if expected_skills is None:
                        expected_skills = skills
                    self.assertEqual(skills, expected_skills)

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
            for target, tree in targets.items():
                for path, data in tree.items():
                    obtained = subprocess.check_output([
                        "git", "-C", remote, "show",
                        f"plugins/v{receipt['version']}:packages/{target}/nession/{path}",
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


if __name__ == "__main__":
    unittest.main()
