---
title: "Nession product Agent Plugin distribution and runtime ownership"
description: "How Nession packages public Agent Plugins and assigns embedded runtime plugin ownership"
topic: engineering
categories: ["architecture", "release", "runtime", "skills"]
status: verified
created_at: 2026-12-04T16:32:01Z
updated_at: 2026-12-07T13:17:24Z
sources: ["https://github.com/BestNathan/nession/blob/ccc1cfe2d4102754fa65e7ad78c074b96dd3f603/docs/architecture/agent-plugins.md","https://github.com/BestNathan/nession/issues/4957","https://github.com/BestNathan/nession/issues/5087"]
---

# Nession product Agent Plugin distribution and runtime ownership

## Decision

Users choose the version, installation, updates, removal and MCP configuration of the public Nession Agent Plugin. The package exporter consumes the approved Skill packages from the core and extension owners. The release binds the three target ZIPs to the Nession workspace version and source commit. Clients discover Tools through the user's authenticated Nession MCP endpoint.

A component that needs a runtime plugin embeds the approved payload and manages its reserved identity in the actual managed execution profile. Its owner is responsible for readiness, reconciliation, rollback and reporting degradation. Session lifecycle remains with the Session owner.

## Production release and Git distribution

The approved release policy makes plugin Git distribution eligible as soon as the stable Release is created and independently verified in the same Main run. Distribution verifies the public Release and approved ruleset revision before requesting the existing Publisher App's repository-scoped Contents-write token. The version tag and Git tree are then read back independently. Recovery reuses the exact published Release version and source.

The distribution job uses no dedicated GitHub Environment. Its trusted Main admission, exact Release readback and policy check guard use of the existing repository Publisher App credential. The approved ruleset digest and App ID are repository Actions variables. A ruleset revision change requires independent administrator re-attestation. Production GitOps approval remains with the production Environment.

## Evidence and limits

Staging release builds produced and verified the standard, Claude Code and Antigravity ZIPs. Native checks exercised installation and Skill discovery for all three clients. The published source also defines Git tree and archive parity, and immutable version tags. The protected release workflow uses the existing repository Publisher and verifies the owner-approved ruleset revision before requesting Contents write. The v1.3.0 Production run verified Release and Git distribution through the old reviewer policy. Qualification of automatic distribution requires the next authorized normal release after retirement of the previous plugin Environment.

- [v1.3.0 Production baseline](https://github.com/BestNathan/nession/actions/runs/47780378942)
- [Staging verification](https://github.com/BestNathan/nession/actions/runs/47347606430)
- [Nession MCP capability Skill publication and cross-host distribution](nession-mcp-capability-skill-publication-and-cross-host-distribution.md)
- [Coding Agent Runtime integration standard](coding-agent-runtime-integration-standard.md)
