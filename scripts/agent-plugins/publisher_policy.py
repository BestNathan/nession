"""Bind the audited plugin writer rules to their live GitHub revision."""

import argparse
import os
from datetime import datetime, timezone

from packages import digest, json_bytes, require
from release import api

RULES = {
    "Plugins / Branch writer": ("branch", "refs/heads/plugins", {"creation", "update"}, True),
    "Plugins / Branch history": (
        "branch", "refs/heads/plugins", {"deletion", "non_fast_forward", "required_linear_history"}, False,
    ),
    "Plugins / Tag writer": ("tag", "refs/tags/plugins/v*", {"creation"}, True),
    "Plugins / Immutable tags": ("tag", "refs/tags/plugins/v*", {"deletion", "update"}, False),
}


def revision(listing, details, app_id, *, verify_actors):
    require(isinstance(listing, list) and len(listing) < 100 and app_id > 0,
            "incomplete ruleset inventory or missing publisher App ID")
    observations = {}
    for name, (target, ref, types, writer) in RULES.items():
        matching = [item for item in listing if item["name"] == name]
        require(len(matching) == 1, f"expected one active repository ruleset: {name}")
        rule_id = matching[0]["id"]
        rule = details[rule_id]
        require(rule["id"] == rule_id and rule["name"] == name
                and rule["target"] == target and rule["enforcement"] == "active"
                and rule["source_type"] == "Repository"
                and rule["conditions"]["ref_name"] == {"include": [ref], "exclude": []}
                and {entry["type"] for entry in rule["rules"]} == types,
                f"incorrect protected plugin ref policy: {name}")
        require(isinstance(rule.get("updated_at"), str) and bool(rule["updated_at"]),
                f"missing live ruleset revision: {name}")
        updated_at = datetime.fromisoformat(rule["updated_at"].replace("Z", "+00:00"))
        require(updated_at.utcoffset() is not None, f"missing ruleset revision timezone: {name}")
        expected = [{"actor_id": app_id, "actor_type": "Integration", "bypass_mode": "always"}] if writer else []
        if verify_actors or "bypass_actors" in rule:
            require(rule.get("bypass_actors") == expected, f"unverified bypass policy: {name}")
        observations[name] = [rule_id, updated_at.astimezone(timezone.utc).isoformat(), rule["conditions"],
                              sorted(rule["rules"], key=lambda entry: entry["type"])]
    return digest(json_bytes({"publisher": app_id, "rulesets": observations}))


def check(listing, details, app_id):
    return revision(listing, details, app_id, verify_actors=True)


def verify_revision(listing, details, app_id, approved):
    require(revision(listing, details, app_id, verify_actors=False) == approved,
            "approved plugin ruleset revision differs; refresh the owner audit before publishing")


def main():
    command = argparse.ArgumentParser(description=__doc__)
    command.add_argument("action", choices=("attest", "verify"))
    args = command.parse_args()
    token = os.environ["GH_TOKEN"]
    app_id = int(os.environ["PUBLISHER_APP_ID"])
    listing = api(token, "rulesets?per_page=100")
    details = {item["id"]: api(token, f"rulesets/{item['id']}")
               for item in listing if item["name"] in RULES}
    if args.action == "attest":
        print(check(listing, details, app_id))
    else:
        verify_revision(listing, details, app_id, os.environ["PLUGIN_RULESET_POLICY_DIGEST"])
        print("Verified the approved plugin branch and immutable version-tag ruleset revision")


if __name__ == "__main__":
    main()
