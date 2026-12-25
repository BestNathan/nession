"""Assemble and verify the exact product plugin trees shipped as release ZIPs."""

import argparse
import base64
from dataclasses import dataclass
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
@dataclass(frozen=True)
class TargetDescriptor:
    target: str
    plugin_name: str
    manifest_path: str
    asset_suffix: str
    distribution_root: str
    allowed_config_paths: frozenset[str]


TARGETS = {
    "standard": TargetDescriptor(
        target="standard",
        plugin_name="nession",
        manifest_path="plugin.json",
        asset_suffix="",
        distribution_root="packages/standard/nession",
        allowed_config_paths=frozenset({"plugin.json", "mcp.json"}),
    ),
    "claude": TargetDescriptor(
        target="claude",
        plugin_name="nession",
        manifest_path=".claude-plugin/plugin.json",
        asset_suffix="-claude",
        distribution_root="packages/claude/nession",
        allowed_config_paths=frozenset({".claude-plugin/plugin.json", ".mcp.json"}),
    ),
    "agy": TargetDescriptor(
        target="agy",
        plugin_name="nession",
        manifest_path=".antigravity-plugin/plugin.json",
        asset_suffix="-agy",
        distribution_root="packages/agy/nession",
        allowed_config_paths=frozenset({".antigravity-plugin/plugin.json", "mcp_config.json"}),
    ),
    "skills": TargetDescriptor(
        target="skills",
        plugin_name="nession-skills",
        manifest_path="plugin.json",
        asset_suffix="-skills",
        distribution_root="packages/skills/nession-skills",
        allowed_config_paths=frozenset({"plugin.json"}),
    ),
}
HISTORICAL_TARGETS = ("standard", "claude", "agy")
SKILLS_METADATA_FILE = "skills-metadata.json"
MANIFESTS = {name: desc.manifest_path for name, desc in TARGETS.items()}
FORBIDDEN_SKILLS_MANIFEST_BINDINGS = (
    "mcp-nession",
    "staging-",
    "Bearer ",
    "app_id",
    "appId",
    "mcpServers",
)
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


def target_descriptor(target):
    require(target in TARGETS, f"unknown plugin target: {target}")
    return TARGETS[target]


def targets_for(source=None):
    if source is None or has_definition(SKILLS_METADATA_FILE, source):
        return TARGETS
    return {name: TARGETS[name] for name in HISTORICAL_TARGETS}


def distribution_root(target):
    return target_descriptor(target).distribution_root


def archive_name(target, version):
    desc = target_descriptor(target)
    return f"nession-plugin{desc.asset_suffix}-{version}.zip"


def check_paths(paths, target=None):
    seen = {}
    files = set(paths)
    require(len(files) == len(paths), "duplicate package path")
    if target is not None:
        allowed_configs = target_descriptor(target).allowed_config_paths
    else:
        allowed_configs = frozenset().union(*(d.allowed_config_paths for d in TARGETS.values()))
    for path in paths:
        parts = path.split("/")
        is_config = path in allowed_configs
        if not is_config:
            require(len(parts) >= 3 and parts[0] == "skills" and path.endswith(".md"),
                    f"unapproved package path: {path}")
        for i, part in enumerate(parts):
            require(is_config or (PATH_PART.fullmatch(part) and not part.endswith(".")),
                    f"unsafe package path: {path}")
            if not is_config:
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


def check_content(files, target=None):
    check_paths(list(files), target=target)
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


def unpack(data, target=None):
    require(len(data) <= MAX_ARCHIVE, "plugin archive too large")
    with zipfile.ZipFile(io.BytesIO(data)) as archive:
        entries = archive.infolist()
        check_paths([entry.filename for entry in entries], target=target)
        require(sum(entry.file_size for entry in entries) <= MAX_ARCHIVE, "plugin tree too large")
        require(all(entry.external_attr >> 16 == REGULAR
                    and entry.compress_type == zipfile.ZIP_STORED
                    and entry.orig_filename == entry.filename
                    for entry in entries), "plugin ZIP contains non-canonical entries")
        files = {entry.filename: archive.read(entry) for entry in entries}
    check_content(files, target=target)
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


def validate_skills_manifest(manifest, schema, version):
    require(
        isinstance(schema, dict)
        and schema.get("$id") == SCHEMA
        and schema.get("additionalProperties") is False
        and set(schema.get("required", ())) == {"$schema", "name"},
        "pinned Agent Plugins manifest schema is invalid",
    )
    expected_keys = {"$schema", "name", "version", "description", "author", "homepage"}
    require(
        isinstance(manifest, dict) and set(manifest) == expected_keys,
        "skills-only plugin.json must contain only $schema, name, version, description, author, and homepage",
    )
    name_schema = schema.get("properties", {}).get("name", {})
    expected_name = TARGETS["skills"].plugin_name
    require(
        manifest["$schema"] == SCHEMA
        and isinstance(manifest["name"], str)
        and manifest["name"] == expected_name
        and 1 <= len(manifest["name"]) <= 64
        and re.fullmatch(name_schema["pattern"], manifest["name"]),
        "skills-only plugin.json name violates the pinned Agent Plugins schema",
    )
    require(
        isinstance(manifest["version"], str)
        and STABLE_VERSION.fullmatch(manifest["version"])
        and manifest["version"] == version,
        "skills-only plugin.json version mismatch",
    )
    require(
        isinstance(manifest["description"], str) and bool(manifest["description"].strip()),
        "skills-only plugin.json description must be a non-empty string",
    )
    require(
        manifest["author"] == {"name": "Nession"}
        and manifest["homepage"] == "https://github.com/BestNathan/nession",
        "skills-only plugin.json author or homepage mismatch",
    )
    encoded = json_bytes(manifest)
    require(not SECRET.search(encoded), "skills-only plugin.json contains secret material")
    text = encoded.decode("utf-8")
    for forbidden in FORBIDDEN_SKILLS_MANIFEST_BINDINGS:
        require(forbidden not in text,
                f"skills-only plugin.json contains forbidden binding: {forbidden!r}")
    return manifest


def verify_skills_archive(data, version, expected_skill_hashes=None, *, source=None):
    tree = unpack(data, target="skills")
    require("plugin.json" in tree, "skills-only archive is missing plugin.json")
    for path in tree:
        if path != "plugin.json":
            require(path.startswith("skills/") and path.endswith(".md"),
                    f"unapproved file in skills-only archive: {path}")
    manifest = json.loads(tree["plugin.json"], object_pairs_hook=unique_object)
    schema = definition_json("agent-plugins-1.0.0.schema.json", source)
    validate_skills_manifest(manifest, schema, version)
    skill_hashes = {path: digest(payload) for path, payload in sorted(tree.items())
                    if path.startswith("skills/")}
    roots = set()
    for path in skill_hashes:
        parts = path.split("/")
        require(len(parts) >= 3, f"unapproved skill path in skills-only archive: {path}")
        roots.add(parts[1])
    require(
        roots == set(EXPECTED_SKILL_ROOTS),
        f"unexpected Skill roots in skills-only archive: {sorted(roots)}",
    )
    for root in EXPECTED_SKILL_ROOTS:
        require(f"skills/{root}/SKILL.md" in skill_hashes,
                f"missing SKILL.md for root {root} in skills-only archive")
    if expected_skill_hashes is not None:
        require(skill_hashes == expected_skill_hashes,
                "skills-only archive Skill digests differ from canonical Skill map")
    return tree


def configuration(target, version, source=None):
    target_descriptor(target)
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
    if target == "skills":
        skills_meta = definition_json(SKILLS_METADATA_FILE, source)
        require(
            set(skills_meta) == {"name", "description"}
            and skills_meta["name"] == TARGETS["skills"].plugin_name
            and isinstance(skills_meta["description"], str)
            and bool(skills_meta["description"].strip()),
            "invalid approved skills-only plugin metadata",
        )
        schema = definition_json("agent-plugins-1.0.0.schema.json", source)
        manifest = {
            "$schema": SCHEMA,
            **metadata,
            "name": skills_meta["name"],
            "description": skills_meta["description"],
        }
        validate_skills_manifest(manifest, schema, version)
        return {TARGETS["skills"].manifest_path: json_bytes(manifest)}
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
    if target == "agy":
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
    raise ValueError(f"unknown plugin target: {target}")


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
    for target, desc in TARGETS.items():
        tree = {**files, **configuration(target, version)}
        check_content(tree, target=target)
        archive = archive_name(target, version)
        data = zip_bytes(tree)
        (output / archive).write_bytes(data)
        receipt["targets"][target] = {
            "archive": archive, "sha256": digest(data), "size": len(data),
            "root": desc.distribution_root, "tree_sha256": digest(json_bytes(tree_hashes(tree))),
        }
    (output / RECEIPT).write_bytes(json_bytes(receipt))
    verify(output, source, version)


def verify(directory, source, version, *, original_definitions=False):
    require(SHA.fullmatch(source) and STABLE_VERSION.fullmatch(version), "invalid release identity")
    source_defs = source if original_definitions else None
    expected_targets = targets_for(source_defs)
    receipt = read_json(directory / RECEIPT)
    require(set(receipt) == {"schema", "source_sha", "version", "skills", "targets"}
            and receipt["schema"] == 1 and receipt["source_sha"] == source
            and receipt["version"] == version and set(receipt["targets"]) == expected_targets.keys(),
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
        desc = expected_targets[target]
        name = archive_name(target, version)
        path = directory / name
        require(set(asset) == {"archive", "sha256", "size", "root", "tree_sha256"}
                and asset["archive"] == name and asset["root"] == desc.distribution_root
                and path.is_file() and not path.is_symlink()
                and path.stat().st_size == asset["size"] <= MAX_ARCHIVE,
                f"missing or invalid plugin asset: {name}")
        data = path.read_bytes()
        require(digest(data) == asset["sha256"], f"plugin archive digest mismatch: {name}")
        tree = unpack(data, target=target)
        if target == "skills":
            verify_skills_archive(data, version, expected_skill_hashes=skills, source=source_defs)
        expected = configuration(target, version, source_defs)
        hashes = tree_hashes(tree)
        require({k: v for k, v in hashes.items() if k.startswith("skills/")} == skills,
                f"plugin Skill map mismatch: {name}")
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
