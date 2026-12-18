"""Deterministic tests of the independent Linux observer's decision."""
from dataclasses import replace
from pathlib import Path
import unittest
from tempfile import TemporaryDirectory

from observe import Process, extension_observations, managed_observations, write_exclusive

CHROME = (1, 11)
AGENT = (1, 12)
HOST = (1, 13)
FOREIGN = (1, 14)
ROOT = Path("/var/tmp/disposable")


def process(pid, parent, executable, args=(), depth=1, filters=0, seccomp=0, nnp=1):
    return Process(pid, pid * 10, parent, executable, args, depth, filters, seccomp, nnp, 0)


def complete():
    return {
        10: process(10, 1, AGENT),
        20: process(20, 1, CHROME, ("--user-data-dir=/var/tmp/disposable/nx-bounded/profile-a",)),
        21: process(21, 20, CHROME, ("--type=zygote",)),
        22: process(22, 21, CHROME, ("--type=renderer",), 3, 1, 2),
        23: process(23, 20, HOST, ("__chrome-native",)),
        30: process(30, 1, CHROME, ("--user-data-dir=/var/tmp/disposable/nx-bounded/profile-b",)),
        31: process(31, 30, CHROME, ("--type=zygote",)),
        32: process(32, 31, CHROME, ("--type=renderer",), 3, 1, 2),
        33: process(33, 30, HOST, ("__chrome-native",)),
    }


class ObservationTests(unittest.TestCase):
    def evaluate(self, processes):
        return extension_observations(processes, CHROME, AGENT, HOST, ROOT)

    def test_two_process_trees_and_kernel_security(self):
        result = self.evaluate(complete())
        self.assertIsNotNone(result)
        self.assertEqual(result["agent_pid"], 10)
        self.assertEqual([profile["renderer_pid"] for profile in result["profiles"]], [22, 32])
        self.assertEqual([profile["native_host_pid"] for profile in result["profiles"]], [23, 33])
        self.assertEqual([profile["renderer_pid_depth"] for profile in result["profiles"]], [3, 3])

    def test_rejects_foreign_identity_or_unrelated_process(self):
        for pid, changes in (
            (22, {"executable": FOREIGN}),
            (22, {"parent": 31}),
            (21, {"start": 99999}),
            (23, {"executable": FOREIGN}),
            (23, {"parent": 30}),
            (23, {"args": ("status",)}),
            (10, {"executable": FOREIGN}),
            (10, {"effective_capabilities": 1}),
            (20, {"no_new_privs": 0}),
            (23, {"effective_capabilities": 1}),
            (30, {"args": ("--user-data-dir=/var/tmp/foreign/nx-bounded/profile-b",)}),
            (30, {"args": ("--user-data-dir=/var/tmp/disposable/nx-other/profile-b",)}),
        ):
            with self.subTest(pid=pid, changes=changes):
                processes = complete()
                processes[pid] = replace(processes[pid], **changes)
                self.assertIsNone(self.evaluate(processes))

    def test_rejects_missing_kernel_assertions(self):
        for changes in ({"namespace_depth": 1}, {"filters": 0}, {"seccomp": 0}, {"no_new_privs": 0}, {"effective_capabilities": 1}):
            with self.subTest(changes=changes):
                processes = complete()
                processes[32] = replace(processes[32], **changes)
                self.assertIsNone(self.evaluate(processes))

    def test_rejects_observed_unsandboxed_renderer_sibling(self):
        processes = complete()
        processes[24] = process(24, 20, CHROME, ("--type=renderer",), 1, 0, 0)
        self.assertIsNone(self.evaluate(processes))

    def test_rejects_missing_or_duplicate_profile_host_or_agent(self):
        for pid in (10, 20, 22, 23, 30, 32, 33):
            with self.subTest(missing=pid):
                processes = complete()
                del processes[pid]
                self.assertIsNone(self.evaluate(processes))
        for pid in (10, 20, 23):
            with self.subTest(duplicate=pid):
                processes = complete()
                processes[40] = replace(processes[pid], pid=40, start=400)
                self.assertIsNone(self.evaluate(processes))


class ManagedObservationTests(unittest.TestCase):
    def processes(self):
        processes = complete()
        for index, browser in enumerate((20, 30), 1):
            profile = (ROOT / ".tmp-bounded" / "instances" /
                       f"00000000-0000-4000-8000-{index:012d}" / "profile")
            processes[browser] = replace(processes[browser], args=(f"--user-data-dir={profile}",))
        return processes

    def test_managed_profiles_have_distinct_sandboxed_process_trees(self):
        processes = self.processes()
        result = managed_observations(processes, CHROME, ROOT)
        self.assertEqual([item["renderer_pid"] for item in result["profiles"]], [22, 32])
        # A managed receipt does not imply any Agent/native-host evidence.
        self.assertEqual(set(result), {"profiles"})
        self.assertNotIn("native_host_pid", result["profiles"][0])

    def test_recognizes_linux_zygote_space_separated_renderer_cmdline(self):
        processes = self.processes()
        processes[22] = replace(
            processes[22],
            args=("/var/lib/nession-ci/chrome-151.0.7922.34/chrome --type=renderer --crashpad-handler-pid=21",),
        )
        processes[32] = replace(
            processes[32],
            args=("/var/lib/nession-ci/chrome-151.0.7922.34/chrome --type=renderer --field-trial-handle=3",),
        )
        result = managed_observations(processes, CHROME, ROOT)
        self.assertIsNotNone(result)
        self.assertEqual([item["renderer_pid"] for item in result["profiles"]], [22, 32])

        # An unsandboxed sibling with space-separated setproctitle cmdline must still fail closed.
        unsandboxed = dict(processes)
        unsandboxed[24] = process(24, 21, CHROME, ("/var/lib/nession-ci/chrome --type=renderer --foo",), 1, 0, 0)
        self.assertIsNone(managed_observations(unsandboxed, CHROME, ROOT))

        # Substring inside another flag must not be mistaken for a renderer switch.
        spoofed = dict(processes)
        spoofed[22] = replace(spoofed[22], args=("/var/lib/nession-ci/chrome --user-data-dir=/tmp/--type=renderer",))
        self.assertIsNone(managed_observations(spoofed, CHROME, ROOT))

    def test_diagnostics_identify_incomplete_observation_without_passing(self):
        processes = self.processes()
        counts = {}
        processes[32] = replace(processes[32], namespace_depth=1)
        self.assertIsNone(managed_observations(processes, CHROME, ROOT, counts))
        self.assertEqual(counts["managed_profiles"], 2)
        self.assertEqual(counts["matched_renderers"], 2)
        self.assertEqual(counts["valid_renderer_sandbox"], 1)
        self.assertTrue(all(isinstance(value, int) for value in counts.values()))

    def test_ready_marker_is_exclusive_and_private(self):
        with TemporaryDirectory() as directory:
            path = Path(directory) / "ready"
            write_exclusive(path, "ready")
            self.assertEqual(path.read_text(), "ready\n")
            self.assertEqual(path.stat().st_mode & 0o777, 0o600)
            with self.assertRaises(FileExistsError):
                write_exclusive(path, "foreign")
            self.assertEqual(path.read_text(), "ready\n")

    def test_managed_observation_rejects_foreign_duplicate_and_unsafe_profiles(self):
        for args in (
            ("--user-data-dir=/var/tmp/foreign/.tmp-bounded/instances/00000000-0000-4000-8000-000000000002/profile",),
            ("--user-data-dir=/var/tmp/disposable/.tmp-other/instances/00000000-0000-4000-8000-000000000002/profile",),
            ("--user-data-dir=/var/tmp/disposable/.tmp-bounded/instances/invalid/profile",),
            self.processes()[20].args,
        ):
            with self.subTest(args=args):
                processes = self.processes()
                processes[30] = replace(processes[30], args=args)
                self.assertIsNone(managed_observations(processes, CHROME, ROOT))
        processes = self.processes()
        processes[34] = process(34, 30, CHROME, ("--type=renderer",), 1, 0, 0)
        self.assertIsNone(managed_observations(processes, CHROME, ROOT))


if __name__ == "__main__":
    unittest.main()
