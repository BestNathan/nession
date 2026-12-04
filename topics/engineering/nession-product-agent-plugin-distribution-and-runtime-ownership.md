---
title: "Nession product Agent Plugin distribution and runtime ownership"
description: "How Nession packages public Agent Plugins and assigns embedded runtime plugin ownership"
topic: engineering
categories: ["architecture", "release", "runtime", "skills"]
status: verified
created_at: 2026-12-04T16:32:01Z
updated_at: 2026-12-04T16:32:01Z
sources: ["https://github.com/BestNathan/nession/blob/6538a3f4cf9d6b6f27cd97b03c140d80fd24e00e/docs/architecture/agent-plugins.md","https://github.com/BestNathan/nession/issues/4957"]
---

# Nession product Agent Plugin distribution and runtime ownership

## Decision

Users choose the version, installation, updates, removal and MCP configuration of the public Nession Agent Plugin. The package exporter consumes the approved Skill packages from the core and extension owners. The release binds the three target ZIPs to the Nession workspace version and source commit. Clients discover Tools through the user's authenticated Nession MCP endpoint.

A component that needs a runtime plugin embeds the approved payload and manages its reserved identity in the actual managed execution profile. Its owner is responsible for readiness, reconciliation, rollback and reporting degradation. Session lifecycle remains with the Session owner.

## Evidence and limits

Staging release builds produced and verified the standard, Claude Code and Antigravity ZIPs. Native checks exercised installation and Skill discovery for all three clients. The published source also defines Git tree and archive parity, immutable version tags, and a dedicated protected writer. Live Git and GitHub Release readback belongs to the first authorized normal Production release.

- [Staging verification](https://github.com/BestNathan/nession/actions/runs/47347606430)
- [Nession MCP capability Skill publication and cross-host distribution](nession-mcp-capability-skill-publication-and-cross-host-distribution.md)
- [Coding Agent Runtime integration standard](coding-agent-runtime-integration-standard.md)
