"""Regression tests for the public product plugin distribution."""
import hashlib
import json
import subprocess
import tempfile
import unittest
import zipfile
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
                {"nession", "nession-claude"},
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
        from publisher_policy import RULES, check

        app_id = 100
        listing = []
        details = {}
        for rule_id, (name, (target, reference, types, writer)) in enumerate(RULES.items(), 1):
            listing.append({"id": rule_id, "name": name})
            details[rule_id] = {
                "source_type": "Repository", "target": target, "enforcement": "active",
                "conditions": {"ref_name": {"include": [reference], "exclude": []}},
                "rules": [{"type": kind} for kind in types],
                "bypass_actors": [{"actor_id": app_id, "actor_type": "Integration",
                                  "bypass_mode": "always"}] if writer else [],
            }
        check(listing, details, app_id)
        with self.assertRaisesRegex(ValueError, "expected one active"):
            check(listing[:-1], details, app_id)
        with self.assertRaisesRegex(ValueError, "unverified bypass"):
            check(listing, details, app_id + 1)
        del details[1]["bypass_actors"]
        with self.assertRaisesRegex(ValueError, "unverified bypass"):
            check(listing, details, app_id)

    def test_projection_is_append_only_and_idempotent(self):
        from distribution import publish, project

        with tempfile.TemporaryDirectory() as temp:
            temp = Path(temp)
            remote = temp / "remote.git"
            subprocess.run(["git", "init", "--bare", "-q", remote], check=True)
            old = publish(str(remote), str(remote), project({"version": "1.2.0"}, {}))
            self.assertEqual(publish(str(remote), str(remote), project({"version": "1.2.0"}, {})), old)
            current_files = project({"version": "1.3.0"}, {})
            current = publish(str(remote), str(remote), current_files)
            self.assertNotEqual(old, current)
            self.assertEqual(
                subprocess.check_output(["git", "-C", remote, "rev-parse", "plugins^"], text=True).strip(), old,
            )
            self.assertEqual(publish(str(remote), str(remote), project({"version": "1.2.0"}, {})), old)
            with self.assertRaisesRegex(ValueError, "backwards"):
                publish(str(remote), str(remote), project({"version": "1.1.0"}, {}))
            with self.assertRaisesRegex(ValueError, "conflict"):
                publish(str(remote), str(remote), {**current_files, "README.md": b"wrong"})


if __name__ == "__main__":
    unittest.main()
