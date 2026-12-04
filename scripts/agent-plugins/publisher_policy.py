"""Read the effective branch and tag writer policy before minting a token."""

import os

from packages import require
from release import api

RULES = {
    "Plugins / Branch writer": ("branch", "refs/heads/plugins", {"creation", "update"}, True),
    "Plugins / Branch history": (
        "branch", "refs/heads/plugins", {"deletion", "non_fast_forward", "required_linear_history"}, False,
    ),
    "Plugins / Tag writer": ("tag", "refs/tags/plugins/v*", {"creation"}, True),
    "Plugins / Immutable tags": ("tag", "refs/tags/plugins/v*", {"deletion", "update"}, False),
}


def check(listing, details, app_id):
    require(isinstance(listing, list) and len(listing) < 100 and app_id > 0,
            "incomplete ruleset inventory or missing dedicated publisher App ID")
    for name, (target, ref, types, writer) in RULES.items():
        matching = [item for item in listing if item["name"] == name]
        require(len(matching) == 1, f"expected one active repository ruleset: {name}")
        rule = details[matching[0]["id"]]
        require(rule["target"] == target and rule["enforcement"] == "active"
                and rule["source_type"] == "Repository"
                and rule["conditions"]["ref_name"] == {"include": [ref], "exclude": []}
                and {entry["type"] for entry in rule["rules"]} == types,
                f"incorrect protected plugin ref policy: {name}")
        expected = [{"actor_id": app_id, "actor_type": "Integration", "bypass_mode": "always"}] if writer else []
        require(rule.get("bypass_actors") == expected, f"unverified bypass policy: {name}")


def main():
    token = os.environ["PLUGIN_RULESET_READ_TOKEN"]
    app_id = int(os.environ["PLUGIN_PUBLISHER_APP_ID"])
    listing = api(token, "rulesets?per_page=100")
    details = {item["id"]: api(token, f"rulesets/{item['id']}")
               for item in listing if item["name"] in RULES}
    check(listing, details, app_id)
    print("Verified active plugin branch and immutable version-tag rulesets")


if __name__ == "__main__":
    main()
