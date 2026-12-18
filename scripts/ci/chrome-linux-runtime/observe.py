#!/usr/bin/env python3
"""Observe a disposable managed or external Chrome fixture from the trusted Linux runner.

The candidate supplies neither the process identities nor the sandbox verdict.
Only fixed executable inode identities and kernel /proc data are consumed.
"""

import argparse
import json
import os
import sys
from pathlib import Path
import time
import uuid
from dataclasses import dataclass


@dataclass(frozen=True)
class Process:
    pid: int
    start: int
    parent: int
    executable: tuple[int, int]
    args: tuple[str, ...]
    namespace_depth: int
    filters: int
    seccomp: int
    no_new_privs: int
    effective_capabilities: int


def identity(path: Path) -> tuple[int, int]:
    info = path.stat()
    return info.st_dev, info.st_ino


def stat_fields(path: Path) -> tuple[int, int]:
    # comm may contain spaces or ')'; the final ')' delimits that field.
    fields = path.read_text().rsplit(")", 1)[1].split()
    return int(fields[1]), int(fields[19])


def snapshot(uid: int, executables: set[tuple[int, int]], counts: dict | None = None) -> dict[int, Process]:
    result = {}
    counts = {} if counts is None else counts
    counts.update(uid_processes=0, unreadable_executables=0, expected_executables=0)
    for path in Path("/proc").iterdir():
        if not path.name.isdecimal():
            continue
        try:
            parent, start = stat_fields(path / "stat")
            status = dict(line.split(":", 1) for line in
                          (path / "status").read_text().splitlines() if ":" in line)
            if [int(item) for item in status["Uid"].split()] != [uid] * 4:
                continue
            counts["uid_processes"] += 1
            try:
                executable = identity(path / "exe")
            except OSError:
                counts["unreadable_executables"] += 1
                continue
            args = ()
            if executable in executables:
                counts["expected_executables"] += 1
                with (path / "cmdline").open("rb") as command:
                    raw = command.read(65537)
                if len(raw) > 65536:
                    continue
                args = tuple(part.decode(errors="replace") for part in raw.split(b"\0") if part)
            process = Process(int(path.name), start, parent, executable, args,
                              len(status["NSpid"].split()), int(status["Seccomp_filters"]),
                              int(status["Seccomp"]), int(status["NoNewPrivs"]),
                              int(status["CapEff"], 16))
            if (parent, start) == stat_fields(path / "stat") and executable == identity(path / "exe"):
                result[process.pid] = process
        except (OSError, KeyError, ValueError, IndexError):
            # A disappearing or unreadable process cannot provide evidence.
            continue
    return result


def descends_from(process: Process, ancestor: Process, processes: dict[int, Process]) -> bool:
    visited = {process.pid}
    while process.parent not in visited:
        parent = processes.get(process.parent)
        if parent is None or parent.start > process.start:
            return False
        if parent == ancestor:
            return True
        visited.add(parent.pid)
        process = parent
    return False


def profile_argument(process: Process) -> Path | None:
    if any(arg.startswith("--type=") for arg in process.args):
        return None
    paths = [Path(arg.removeprefix("--user-data-dir=")) for arg in process.args
             if arg.startswith("--user-data-dir=")]
    if len(paths) != 1:
        return None
    return paths[0] if paths[0].is_absolute() else None


def browser_profile(process: Process, fixture_root: Path) -> Path | None:
    profile = profile_argument(process)
    if (profile is not None and profile.is_absolute() and profile.parent.parent == fixture_root
            and profile.parent.name.startswith("nx-") and profile.name in {"profile-a", "profile-b"}):
        return profile
    return None


def unprivileged(process: Process) -> bool:
    return process.no_new_privs == 1 and process.effective_capabilities == 0


def sandbox_observation(browser: Process, renderer: Process) -> dict | None:
    if (not unprivileged(browser) or not unprivileged(renderer)
            or renderer.namespace_depth <= browser.namespace_depth
            or renderer.filters <= browser.filters
            or renderer.seccomp != 2):
        return None
    return {
        "browser_pid": browser.pid, "browser_start": browser.start,
        "renderer_pid": renderer.pid, "renderer_start": renderer.start,
        "browser_pid_depth": browser.namespace_depth,
        "renderer_pid_depth": renderer.namespace_depth,
        "browser_filters": browser.filters, "renderer_filters": renderer.filters,
        "seccomp": renderer.seccomp, "no_new_privs": renderer.no_new_privs,
        "browser_cap_eff": browser.effective_capabilities,
        "renderer_cap_eff": renderer.effective_capabilities,
        "browser_no_new_privs": browser.no_new_privs,
    }


def is_renderer(process: Process) -> bool:
    # On Linux, Chrome's zygote forks renderers and rewrites /proc/<pid>/cmdline
    # via setproctitle with space-separated arguments inside one NUL entry.
    return any(token == "--type=renderer" for arg in process.args for token in arg.split())


def observed_renderers(browser: Process, chrome: tuple[int, int],
                       processes: dict[int, Process], counts: dict | None = None) -> dict | None:
    renderers = [proc for proc in processes.values() if proc.executable == chrome
                 and is_renderer(proc) and descends_from(proc, browser, processes)]
    observations = [sandbox_observation(browser, proc) for proc in renderers]
    if counts is not None:
        counts["descendant_chrome"] += sum(
            proc.executable == chrome and descends_from(proc, browser, processes)
            for proc in processes.values()
        )
        counts["matched_renderers"] += len(renderers)
        counts["valid_renderer_sandbox"] += sum(item is not None for item in observations)
    if not observations or any(observation is None for observation in observations):
        return None
    return observations[0]


def managed_profile(process: Process, fixture_root: Path) -> Path | None:
    profile = profile_argument(process)
    if profile is None:
        return None
    try:
        fixture, instances, chrome_id, leaf = profile.relative_to(fixture_root).parts
        if (fixture.startswith(".tmp") and instances == "instances" and leaf == "profile"
                and str(uuid.UUID(chrome_id)) == chrome_id):
            return profile
    except ValueError:
        pass
    return None


def managed_observations(processes: dict[int, Process], chrome: tuple[int, int],
                         fixture_root: Path, counts: dict | None = None) -> dict | None:
    counts = {} if counts is None else counts
    counts.update(chrome_processes=0, browser_arguments=0, managed_profiles=0,
                  renderer_arguments=0, descendant_chrome=0,
                  matched_renderers=0, valid_renderer_sandbox=0)
    browsers = {}
    for proc in processes.values():
        if proc.executable != chrome:
            continue
        counts["chrome_processes"] += 1
        if is_renderer(proc):
            counts["renderer_arguments"] += 1
        if profile_argument(proc) is not None:
            counts["browser_arguments"] += 1
        profile = managed_profile(proc, fixture_root)
        if profile is None:
            continue
        if profile in browsers:
            return None
        browsers[profile] = proc
    counts["managed_profiles"] = len(browsers)
    if len(browsers) != 2 or len({profile.parents[2] for profile in browsers}) != 1:
        return None
    result = [observed_renderers(browser, chrome, processes, counts)
              for browser in browsers.values()]
    if any(observation is None for observation in result):
        return None
    return {"profiles": result}


def extension_observations(processes: dict[int, Process], chrome: tuple[int, int],
                           agent: tuple[int, int], host: tuple[int, int],
                           fixture_root: Path) -> dict | None:
    agents = [proc for proc in processes.values() if proc.executable == agent]
    if len(agents) != 1 or not unprivileged(agents[0]):
        return None
    browsers = {}
    for proc in processes.values():
        if proc.executable != chrome:
            continue
        profile = browser_profile(proc, fixture_root)
        if profile is None:
            continue
        if profile.name in browsers:
            return None
        browsers[profile.name] = (profile, proc)
    if set(browsers) != {"profile-a", "profile-b"}:
        return None
    if browsers["profile-a"][0].parent != browsers["profile-b"][0].parent:
        return None
    result = []
    for profile_name in ("profile-a", "profile-b"):
        _, browser = browsers[profile_name]
        children = [proc for proc in processes.values() if descends_from(proc, browser, processes)]
        observation = observed_renderers(browser, chrome, processes)
        hosts = [proc for proc in children if proc.executable == host and "__chrome-native" in proc.args]
        if observation is None or len(hosts) != 1 or not unprivileged(hosts[0]):
            return None
        result.append(dict(observation, native_host_pid=hosts[0].pid,
                           native_host_start=hosts[0].start,
                           native_host_cap_eff=hosts[0].effective_capabilities,
                           native_host_no_new_privs=hosts[0].no_new_privs))
    return {"agent_pid": agents[0].pid, "agent_start": agents[0].start,
            "agent_cap_eff": agents[0].effective_capabilities,
            "agent_no_new_privs": agents[0].no_new_privs, "profiles": result}


def write_exclusive(path: Path, record: str) -> None:
    descriptor = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
    with os.fdopen(descriptor, "w") as output:
        output.write(record + "\n")


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--uid", required=True, type=int)
    parser.add_argument("--browser", required=True, type=Path)
    parser.add_argument("--mode", choices=("extension", "managed"), default="extension")
    parser.add_argument("--agent", type=Path)
    parser.add_argument("--host", type=Path)
    parser.add_argument("--fixture-root", required=True, type=Path)
    parser.add_argument("--seconds", type=int, default=120)
    parser.add_argument("--output", type=Path)
    parser.add_argument("--ready", type=Path)
    args = parser.parse_args()
    if os.geteuid() != 0 or args.uid <= 0 or not 0 < args.seconds <= 180:
        parser.error("the trusted observer requires root and a bounded non-root test identity")
    chrome = identity(args.browser)
    if args.mode == "extension":
        if args.agent is None or args.host is None:
            parser.error("extension mode requires exact Agent and native host executables")
        agent, host = map(identity, (args.agent, args.host))
        if len({chrome, agent, host}) != 3:
            parser.error("expected distinct Chrome, Agent and native host executables")
    elif args.agent is not None or args.host is not None:
        parser.error("managed mode does not accept external host identities")
    fixture_root = args.fixture_root.resolve(strict=True)
    deadline = time.monotonic() + args.seconds
    peaks = {}
    samples = 0
    while time.monotonic() < deadline:
        counts = {}
        if args.mode == "extension":
            observed = extension_observations(snapshot(args.uid, {chrome, agent, host}, counts),
                                              chrome, agent, host, fixture_root)
        else:
            observed = managed_observations(snapshot(args.uid, {chrome}, counts), chrome, fixture_root, counts)
        samples += 1
        for key, count in counts.items():
            peaks[key] = max(peaks.get(key, 0), count)
        if samples == 1 and args.ready is not None:
            write_exclusive(args.ready, "ready")
        if observed is not None:
            record = json.dumps(dict(observed, fixture_uid=args.uid), separators=(",", ":"))
            if args.output is None:
                print(record)
            else:
                write_exclusive(args.output, record)
            return
        # Managed Chrome completes quickly; keep the same bounded deadline
        # while sampling more frequently after the trusted readiness handshake.
        time.sleep(0.02 if args.mode == "managed" else 0.1)
    print(json.dumps({"observer_samples": samples, "peak_counts": peaks}, separators=(",", ":")),
          file=sys.stderr)
    raise SystemExit(f"no complete two-profile {args.mode} sandbox observation")


if __name__ == "__main__":
    main()
