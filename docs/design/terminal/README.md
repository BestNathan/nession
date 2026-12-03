# Terminal platform requirements (#1094–#1096, #1309)

Upstream: [`VISION.md`](../../../VISION.md) → [`PRINCIPLE.md`](../../../PRINCIPLE.md) → [Terminal Surface](../design-system/patterns/terminal-surface.md).

GitHub requirements (Approved):

| Issue | Topic | Canonical design |
|-------|--------|------------------|
| [#321](https://github.com/BestNathan/nession/issues/321) | Live scrollback & attach bootstrap | [scrollback-bootstrap.md](scrollback-bootstrap.md) |
| [#1096](https://github.com/BestNathan/nession/issues/1096) | PTY-faithful Web/App interaction & TUI compatibility | [interaction-semantics.md](interaction-semantics.md) |
| [#1095](https://github.com/BestNathan/nession/issues/1095) | Multi-client Controller / Observer | [multi-client-ownership.md](multi-client-ownership.md) |
| [#1094](https://github.com/BestNathan/nession/issues/1094) | Terminal stream, checkpoints & replay | [stream-replay.md](stream-replay.md) |
| [#1309](https://github.com/BestNathan/nession/issues/1309) | Session runtime = single lifecycle authority | [session-runtime-ownership.md](session-runtime-ownership.md) |
| [#2286](https://github.com/BestNathan/nession/issues/2286) | Active-device handoff and terminal ownership | [multi-client-ownership.md](multi-client-ownership.md) |
| [#2487](https://github.com/BestNathan/nession/issues/2487) | Fixed terminal columns, adaptive font and release configuration | [terminal-sizing.md](terminal-sizing.md) |
| [#2581](https://github.com/BestNathan/nession/issues/2581) | Xterm Engine and Terminal component ownership | [../../architecture/terminal-engine.md](../../architecture/terminal-engine.md) |
| [#1645](https://github.com/BestNathan/nession/issues/1645) / [#1927](https://github.com/BestNathan/nession/issues/1927) | Terminal buffer continuity, parser ACK, atomic checkpoint & recovery RFC v2 | [ahp-inspired-terminal-consistency.md](ahp-inspired-terminal-consistency.md) |
| [#4872](https://github.com/BestNathan/nession/issues/4872) | Interactive Ctrl+D consumed as client intent (data paths unchanged) | [interaction-semantics.md](interaction-semantics.md) |

Related: [#1081](https://github.com/BestNathan/nession/issues/1081) (App shell gestures).

**#1645 implementation:** [P0 #1648](https://github.com/BestNathan/nession/issues/1648) completed; [P1 #1924](https://github.com/BestNathan/nession/issues/1924) renderer writer/cursors; [P2 #1925](https://github.com/BestNathan/nession/issues/1925) Agent checkpoint/replay/flow control; [P3 #1926](https://github.com/BestNathan/nession/issues/1926) Relay parity/E2E. Original Draft PR #1646 is superseded by canonical RFC v2 PR #1922.

## Dependency graph

```text
#321 scrollback/bootstrap ──► the snapshot a client attaches onto; the
        │                     transport that decides what xterm sees
        ▼
#1096 PTY semantics ──► one encoder/router; no app-specific branches
        │
        ├──────────────────┐
        ▼                  ▼
#1095 control lease    #1094 stream + replay
(observer resize)      (ordered output+resize; read-only replay)
        │                  │
        └────────┬─────────┘
                 ▼
     Observer replay while live continues (#1095 + #1094)
```

#321 sits above #1096 rather than beside it: the attach transport
(`AttachMode::Control`) is what makes #1096's mode criteria observable from the
browser at all, and #1096's criterion 13 — the mode a reattached client comes
back in — is satisfied *by* the bootstrap.

**Implementation order**

1. **#1096** — Shared `TerminalInteractionController`; remove Ctrl+D hijack; semantic keys/paste/mouse; deterministic TUI fixture. No protocol change required for v1.
2. **#1095** — Session-scoped control generation; agent rejects stale input/resize; Web/App Controller/Observer UX. Resize authority builds on #1096’s single-controller path.
3. **#1094** — New terminal Protocol Units (stream cursor, checkpoint, replay range); agent retention; Web resume/gap + separate replay instance. Uses ordered resize from #1096 and observer model from #1095.

**Later amendment:** #4872 consumes the interactive Ctrl+D chord on the client
surfaces (Web desktop keyboard, App/mobile capsule, native CLI key event) as a
client intent before encoding. #4695 SC-01 keeps the rest of its native CLI
forwarding and single-reader contract, with only this chord carved out; native
CLI detach is unchanged and its contract remains with #4695; #4860's
explicit-key action remains programmatic data and still writes `0x04`. #1096's
byte semantics still hold for every data path, including a literal `0x04`
supplied through paste or an explicit programmatic input API.

**Ship rule:** Do not close #1094–#1096 until each issue’s Success Criteria checkboxes are satisfied in code/tests; design docs here are upstream constraints, not completion.
