"""Assemble and verify the exact product plugin trees shipped as release ZIPs."""

import argparse
import base64
import hashlib
import io
import json
import posixpath
import re
import stat
import subprocess
import sys
import zipfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
DEFINITIONS = ROOT / "plugins/product/nession"
SCHEMA = "https://agent-plugins.org/schemas/1.0.0/plugin.schema.json"
MCP_SCHEMA = "https://agent-plugins.org/schemas/1.0.0/mcp.schema.json"
PRODUCTION_MCP_URL = "https://mcp-nession.bestnathan.top/mcp"
MCP_SCOPE = "nession:mcp"
MANIFESTS = {
    "standard": "plugin.json",
    "claude": ".claude-plugin/plugin.json",
    "agy": ".antigravity-plugin/plugin.json",
}
EXPECTED_SKILL_ROOTS = (
    "nession",
    "nession-coding-agent",
    "nession-claude",
    "nession-agy",
    "nession-chrome",
)
STABLE_VERSION = re.compile(r"(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)")
SHA = re.compile(r"[0-9a-f]{40}")
HASH = re.compile(r"[0-9a-f]{64}")
PATH_PART = re.compile(r"[A-Za-z0-9_-][A-Za-z0-9_.-]*")
SECRET = re.compile(
    rb"-----BEGIN [A-Z ]*PRIVATE KEY-----|\b(?:gh[pousr]_[A-Za-z0-9]{30,}"
    rb"|github_pat_[A-Za-z0-9_]{30,}|sk-(?:proj-)?[A-Za-z0-9_-]{30,}"
    rb"|AKIA[A-Z0-9]{16}|xox[baprs]-[A-Za-z0-9-]{20,})\b"
)
PUBLIC_RELEASE_URL = re.compile(
    r"https://github\.com/BestNathan/nession/releases/[^\s)`\"']+"
)
PROHIBITED_SKILL_PATTERNS = (
    (
        "internal source path",
        re.compile(
            r"(?:\b(?:crates|scripts|gates)/|\bweb/src/|\.github/|\bdocs/(?:architecture|design)/"
            r"|\bDockerfile\.[A-Za-z0-9_.-]+|\bCargo\.toml\b|\brust-toolchain\.toml\b"
            r"|\b[A-Za-z0-9_-]+\.(?:rs|tsx?|py|sh)\b)"
        ),
    ),
    (
        "source line reference",
        re.compile(r"\.(?:rs|md|toml|tsx?|py|sh):[0-9]+(?:-[0-9]+)?\b"),
    ),
    (
        "historical issue or PR reference",
        re.compile(r"(?<![A-Za-z0-9_/])#[0-9]{3,6}\b|\bPR\s*#?[0-9]+\b"),
    ),
    (
        "manual provenance or static historical version prose",
        re.compile(
            r"(?mi)^##\s+Provenance\b|\bVerified against\b.*\b(?:workspace version|release tag|worktree)\b"
            r"|\bnewest observed release tag\b|\bworktree\b"
        ),
    ),
    (
        "development skill or internal surface leakage",
        re.compile(r"\.claude/skills|\.agents/skills|\bSuperpowers\b|\bImpeccable\b"),
    ),
)
MARKDOWN_LINK = re.compile(r"\[[^\]]*\]\(([^)\s]+)\)")
SKILL_URI_REF = re.compile(r"skill://([a-z0-9-]+/[A-Za-z0-9_./-]+\.md)")
MAX_ARCHIVE = 32 * 1024 * 1024
REGULAR = stat.S_IFREG | 0o644
RECEIPT = "plugin-release.json"


def require(condition, message):
    if not condition:
        raise ValueError(message)


def git(*args):
    return subprocess.check_output(["git", *args], cwd=ROOT, text=True).strip()


def digest(data):
    return hashlib.sha256(data).hexdigest()


def json_bytes(data):
    return (json.dumps(data, sort_keys=True, indent=2, ensure_ascii=False) + "\n").encode()


def read_json(path):
    return json.loads(path.read_bytes(), object_pairs_hook=unique_object)


def unique_object(pairs):
    result = {}
    for key, value in pairs:
        require(key not in result, f"duplicate JSON key: {key}")
        result[key] = value
    return result


def archive_name(target, version):
    suffix = "" if target == "standard" else f"-{target}"
    return f"nession-plugin{suffix}-{version}.zip"


def check_paths(paths):
    seen = {}
    files = set(paths)
    require(len(files) == len(paths), "duplicate package path")
    for path in paths:
        parts = path.split("/")
        if path in MANIFESTS.values() or path in {"mcp.json", ".mcp.json"}:
            continue
        require(len(parts) >= 3 and parts[0] == "skills" and path.endswith(".md")
                or path == "mcp_config.json", f"unapproved package path: {path}")
        for i, part in enumerate(parts):
            require(PATH_PART.fullmatch(part) and not part.endswith("."),
                    f"unsafe package path: {path}")
            stem = part.split(".")[0].upper()
            require(stem not in {"CON", "PRN", "AUX", "NUL"}
                    and not re.fullmatch(r"(COM|LPT)[1-9]", stem), f"reserved path: {path}")
            prefix = "/".join(parts[:i + 1])
            require(seen.setdefault(prefix.lower(), prefix) == prefix,
                    f"case-colliding package path: {path}")
            require(i == len(parts) - 1 or prefix not in files,
                    f"file shadows a directory: {path}")


def check_skill_markdown(path, text, skill_files):
    sanitized = PUBLIC_RELEASE_URL.sub("", text)
    for label, pattern in PROHIBITED_SKILL_PATTERNS:
        match = pattern.search(sanitized)
        require(
            match is None,
            f"product Skill {path} violates content boundary ({label}): {match.group(0)!r}"
            if match
            else "",
        )
    for raw_target in MARKDOWN_LINK.findall(text):
        if raw_target.startswith(("http://", "https://", "#")):
            continue
        target = raw_target.split("#", 1)[0]
        if not target:
            continue
        if target.startswith("skill://"):
            if "<" in target or ">" in target:
                continue
            resolved = "skills/" + target[len("skill://"):]
            require(
                resolved in skill_files,
                f"product Skill {path} has unresolved skill URI: {raw_target}",
            )
            continue
        resolved = posixpath.normpath(posixpath.join(posixpath.dirname(path), target))
        require(
            resolved.startswith("skills/") and resolved in skill_files,
            f"product Skill {path} has unresolved relative link: {raw_target} -> {resolved}",
        )
    for rel_uri in SKILL_URI_REF.findall(text):
        resolved = f"skills/{rel_uri}"
        require(
            resolved in skill_files,
            f"product Skill {path} has unresolved cross-skill URI: skill://{rel_uri}",
        )


def check_content(files):
    check_paths(list(files))
    skill_files = {p for p in files if p.startswith("skills/")}
    for path, data in files.items():
        require(b"\x00" not in data and not SECRET.search(data), f"unsafe content in {path}")
        require(path.rsplit("/", 1)[-1].casefold() not in {"agents.md", "claude.md"},
                f"development instructions in package: {path}")
        if path in skill_files:
            try:
                text = data.decode("utf-8")
            except UnicodeDecodeError as error:
                raise ValueError(f"non-UTF-8 product Skill {path}: {error}") from error
            check_skill_markdown(path, text, skill_files)


def zip_bytes(files):
    out = io.BytesIO()
    with zipfile.ZipFile(out, "w", compression=zipfile.ZIP_STORED) as archive:
        for path, data in sorted(files.items()):
            entry = zipfile.ZipInfo(path, date_time=(1980, 1, 1, 0, 0, 0))
            entry.create_system = 3
            entry.external_attr = REGULAR << 16
            archive.writestr(entry, data)
    return out.getvalue()


def unpack(data):
    require(len(data) <= MAX_ARCHIVE, "plugin archive too large")
    with zipfile.ZipFile(io.BytesIO(data)) as archive:
        entries = archive.infolist()
        check_paths([entry.filename for entry in entries])
        require(sum(entry.file_size for entry in entries) <= MAX_ARCHIVE, "plugin tree too large")
        require(all(entry.external_attr >> 16 == REGULAR
                    and entry.compress_type == zipfile.ZIP_STORED
                    and entry.orig_filename == entry.filename
                    for entry in entries), "plugin ZIP contains non-canonical entries")
        files = {entry.filename: archive.read(entry) for entry in entries}
    check_content(files)
    require(zip_bytes(files) == data, "non-deterministic plugin ZIP metadata")
    return files


def tree_hashes(files):
    return {path: digest(data) for path, data in sorted(files.items())}


def definition(name, source=None):
    if source is None:
        return (DEFINITIONS / name).read_bytes()
    require(SHA.fullmatch(source), "invalid plugin definition source SHA")
    return subprocess.check_output(
        ["git", "show", f"{source}:plugins/product/nession/{name}"], cwd=ROOT,
    )


def has_definition(name, source):
    if source is None:
        return (DEFINITIONS / name).is_file()
    require(SHA.fullmatch(source), "invalid plugin definition source SHA")
    completed = subprocess.run(
        ["git", "cat-file", "-e", f"{source}:plugins/product/nession/{name}"],
        cwd=ROOT,
        capture_output=True,
        check=False,
    )
    return completed.returncode == 0


def definition_json(name, source):
    return json.loads(definition(name, source), object_pairs_hook=unique_object)


def metadata_for(version, source):
    metadata = definition_json("metadata.json", source)
    require(set(metadata) == {"name", "description", "author", "homepage"}
            and metadata["name"] == "nession"
            and metadata["author"] == {"name": "Nession"}
            and isinstance(metadata["description"], str) and bool(metadata["description"])
            and metadata["homepage"] == "https://github.com/BestNathan/nession",
            "invalid approved product plugin metadata")
    return {**metadata, "version": version}


def validate_standard_mcp(mcp, schema, *, expected_url=PRODUCTION_MCP_URL):
    require(
        isinstance(schema, dict)
        and schema.get("$id") == MCP_SCHEMA
        and schema.get("additionalProperties") is False
        and set(schema.get("required", ())) == {"$schema", "mcpServers"},
        "pinned Agent Plugins MCP schema is invalid",
    )
    streamable = schema.get("$defs", {}).get("streamableHttpServer", {})
    require(
        isinstance(streamable, dict)
        and streamable.get("additionalProperties") is False
        and streamable.get("properties", {}).get("type", {}).get("const") == "streamable-http",
        "pinned Agent Plugins MCP schema lacks closed streamable-http definition",
    )
    require(
        isinstance(mcp, dict)
        and set(mcp) == {"$schema", "mcpServers"}
        and mcp["$schema"] == MCP_SCHEMA,
        "standard mcp.json must match the pinned Agent Plugins MCP schema",
    )
    servers = mcp["mcpServers"]
    require(
        isinstance(servers, dict) and set(servers) == {"nession"},
        "standard mcp.json must declare exactly one server named nession",
    )
    server = servers["nession"]
    # The closed Agent Plugins 1.0.0 streamableHttpServer schema allows only
    # type/url/headers (additionalProperties: false); Codex CLI rejects unknown
    # keys such as extensions. OAuth/CIMD is discovered via MCP/.well-known.
    require(
        isinstance(server, dict)
        and set(server) == {"type", "url"}
        and server["type"] == "streamable-http",
        "standard mcp.json nession server must declare only streamable-http type and url",
    )
    url = server["url"]
    require(
        isinstance(url, str)
        and url.startswith("https://")
        and "?" not in url
        and "#" not in url
        and "@" not in url
        and url == expected_url,
        f"standard mcp.json URL must be exact production HTTPS endpoint {expected_url}",
    )
    encoded = json_bytes(mcp)
    require(not SECRET.search(encoded), "standard mcp.json contains secret material")
    return mcp


def configuration(target, version, source=None):
    metadata = metadata_for(version, source)
    if target == "standard":
        manifest = {"$schema": SCHEMA, **metadata}
        schema = definition_json("agent-plugins-1.0.0.schema.json", source)
        require(schema["$id"] == SCHEMA and schema["additionalProperties"] is False
                and set(schema["required"]) <= manifest.keys() <= schema["properties"].keys()
                and re.fullmatch(schema["properties"]["name"]["pattern"], manifest["name"]),
                "standard manifest violates the pinned Agent Plugins schema")
        result = {MANIFESTS[target]: json_bytes(manifest)}
        if source is None or has_definition("standard-mcp.json", source):
            mcp = definition_json("standard-mcp.json", source)
            mcp_schema = definition_json("agent-plugins-1.0.0-mcp.schema.json", source)
            validate_standard_mcp(mcp, mcp_schema)
            result["mcp.json"] = json_bytes(mcp)
        return result
    if target == "claude":
        options = definition_json("claude-options.json", source)
        require(set(options) == {"endpoint", "token"}
                and all(option["type"] == "string" and option["required"] is True
                        and set(option).issubset({"type", "title", "description", "required", "sensitive"})
                        for option in options.values())
                and options["token"]["sensitive"] is True,
                "Claude MCP must prompt for a sensitive token and endpoint")
        manifest = {**metadata, "userConfig": options}
        mcp = definition_json("claude-mcp.json", source)
        require(mcp == {"mcpServers": {"nession": {
            "type": "http",
            "url": "${user_config.endpoint}",
            "headers": {"Authorization": "Bearer ${user_config.token}"},
        }}}, "invalid Claude MCP configuration")
        return {MANIFESTS[target]: json_bytes(manifest), ".mcp.json": json_bytes(mcp)}
    agy = definition_json("agy-mcp.json", source)
    server = agy["mcpServers"]["nession"]
    require(set(agy) == {"mcpServers"} and set(agy["mcpServers"]) == {"nession"}
            and set(server) == {"url", "headers", "variables"}
            and server["url"] == "${NESSION_MCP_URL}"
            and server["headers"] == {"Authorization": "Bearer ${NESSION_MCP_TOKEN}"}
            and [item["name"] for item in server["variables"]]
            == ["NESSION_MCP_URL", "NESSION_MCP_TOKEN"], "invalid AGY MCP configuration")
    manifest = {**metadata, "displayName": "Nession"}
    return {MANIFESTS[target]: json_bytes(manifest), "mcp_config.json": json_bytes(agy)}


def build(source, output, exact):
    require(SHA.fullmatch(source) and git("rev-parse", "HEAD") == source,
            "plugin source must be the exact checked-out commit")
    if exact:
        require(not git("status", "--porcelain", "--untracked-files=all"),
                "exact release packaging requires a clean source checkout")
    subprocess.run(["./gates/run", "release-version-consistency"], cwd=ROOT,
                   check=True, stdout=sys.stderr)
    export = subprocess.check_output(
        ["cargo", "run", "--locked", "--quiet", "-p", "nession-claude-code",
         "--example", "export_product_skills"], cwd=ROOT)
    version = read_json(ROOT / "web/package.json")["version"]
    require(STABLE_VERSION.fullmatch(version), "plugin version must be stable")
    skills, files = [], {}
    for package in json.loads(export):
        root = package["root_name"]
        require(package["owner_version"] == version, f"Skill version differs for {root}")
        skill = {key: package[key] for key in ("owner_id", "owner_version", "root_name", "content_digest")}
        published = {}
        for entry in package["files"]:
            path = f"skills/{root}/{entry['path']}"
            require(path not in files, f"duplicate approved Skill path: {path}")
            data = base64.b64decode(entry["content_base64"], validate=True)
            files[path] = data
            published[path] = digest(data)
        skills.append({**skill, "files": published})
    check_content(files)
    receipt = {"schema": 1, "source_sha": source, "version": version, "skills": skills, "targets": {}}
    output.mkdir(parents=True)
    for target in MANIFESTS:
        tree = {**files, **configuration(target, version)}
        check_content(tree)
        archive = archive_name(target, version)
        data = zip_bytes(tree)
        (output / archive).write_bytes(data)
        receipt["targets"][target] = {
            "archive": archive, "sha256": digest(data), "size": len(data),
            "root": f"packages/{target}/nession", "tree_sha256": digest(json_bytes(tree_hashes(tree))),
        }
    (output / RECEIPT).write_bytes(json_bytes(receipt))
    verify(output, source, version)


def verify(directory, source, version, *, original_definitions=False):
    require(SHA.fullmatch(source) and STABLE_VERSION.fullmatch(version), "invalid release identity")
    receipt = read_json(directory / RECEIPT)
    require(set(receipt) == {"schema", "source_sha", "version", "skills", "targets"}
            and receipt["schema"] == 1 and receipt["source_sha"] == source
            and receipt["version"] == version and set(receipt["targets"]) == MANIFESTS.keys(),
            "invalid release receipt identity or target set")
    skills = {}
    roots = set()
    for skill in receipt["skills"]:
        root = skill["root_name"]
        require(root not in roots and re.fullmatch(r"nession(?:-[a-z0-9-]+)?", root)
                and skill["owner_version"] == version
                and re.fullmatch(r"sha256:[0-9a-f]{64}", skill["content_digest"]),
                "invalid or repeated Skill identity")
        roots.add(root)
        hashes = skill["files"]
        require(f"skills/{root}/SKILL.md" in hashes
                and all(path.startswith(f"skills/{root}/") and HASH.fullmatch(value)
                        for path, value in hashes.items()), f"invalid Skill file receipt for {root}")
        skills.update(hashes)
    require(
        roots == set(EXPECTED_SKILL_ROOTS),
        f"unexpected Skill roots: {sorted(roots)} (expected {sorted(EXPECTED_SKILL_ROOTS)})",
    )
    verified = {}
    for target, asset in receipt["targets"].items():
        name = archive_name(target, version)
        path = directory / name
        require(set(asset) == {"archive", "sha256", "size", "root", "tree_sha256"}
                and asset["archive"] == name and asset["root"] == f"packages/{target}/nession"
                and path.is_file() and not path.is_symlink()
                and path.stat().st_size == asset["size"] <= MAX_ARCHIVE,
                f"missing or invalid plugin asset: {name}")
        data = path.read_bytes()
        require(digest(data) == asset["sha256"], f"plugin archive digest mismatch: {name}")
        tree = unpack(data)
        expected = configuration(target, version, source if original_definitions else None)
        hashes = tree_hashes(tree)
        require(hashes == {**skills, **tree_hashes(expected)}
                and digest(json_bytes(hashes)) == asset["tree_sha256"],
                f"plugin tree mismatch: {name}")
        verified[target] = tree
    return receipt, verified


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    command = parser.add_subparsers(required=True, dest="command")
    build_parser = command.add_parser("build")
    build_parser.add_argument("source")
    build_parser.add_argument("output", type=Path)
    build_parser.add_argument("--exact", action="store_true")
    verify_parser = command.add_parser("verify")
    verify_parser.add_argument("directory", type=Path)
    verify_parser.add_argument("source")
    verify_parser.add_argument("version")
    args = parser.parse_args()
    try:
        if args.command == "build":
            build(args.source, args.output, args.exact)
        else:
            verify(args.directory, args.source, args.version)
    except (OSError, ValueError, KeyError, TypeError, subprocess.CalledProcessError,
            zipfile.BadZipFile) as error:
        parser.exit(1, f"product plugins: {error}\n")


if __name__ == "__main__":
    main()
