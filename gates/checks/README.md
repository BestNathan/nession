# Gate checks

Concrete Gates live here: `<gate-id> -> gates/checks/<gate-id>.sh`.

The filename stem and declared `GATE_ID` must match exactly. Independently routable checks with different failure/repair semantics use different IDs.

Use `../run --list`, `../run --describe <id>`, and `../run --validate`. Declare the Gate’s matching mode, checked inputs and typed execution requirements in its literal header. The pattern grammar and shadow rollout are documented in [the Gate guide](../README.md#gate-owned-impact-declarations).
