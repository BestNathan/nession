# Terminal Reference — Requirement #4877

Requirement: https://github.com/BestNathan/nession/issues/4877. Entry: [index.html](index.html). Required interactive design candidate, not a production implementation.

## Scenario and fidelity contract
Question: can the same terminal span disclose multiple capability-owned views without stealing terminal clicks, and can App discover the same references without hover? Web pointer enters settings path -> Picker -> Files / Claude -> switch/back -> explicit resource Workspace. App 390/375 uses + -> References -> settings.json -> Picker -> same capability View. Issue #4899 is a synthetic domain-discovery fixture (not an actual issue read); verify/reject/unknown controls are outside the product. URL and OSC 8 illustrate common recognition. Session switch/Claude disable and recent/empty fixtures invalidate scope or matches. No auto navigation, no automatic external URL visit.

## Current baseline and intentional delta
Reviewed main 8075e37cddf13f54559d4c4dc9c29631eb4f1af9: WebLayout -> Sidebar + ShellMain -> TerminalWell/TerminalSurface; AppLayout -> AppLayers -> ShellMain Terminal/Workspace; FixtureTerminal renders TerminalSurface. Capsule uses + and one Peek, Workspace owns deeper route. The preview approximates these with one Web sidebar, one terminal well and one capsule; App omits the sidebar from the DOM, uses the Sessions/Terminal/Workspace layers and one header/Back. Host owns picker/close/navigation; Files and Claude own different body markup. New Reference Peek is the deliberate change to #3187 direct click/tap. Tokens snapshot from main, plain HTML approximation; no pixel parity assertion. IA source-reviewed only; fixture comparison/browser verification unverified.

## Fidelity
All output, settings and repository identity are synthetic; no real terminal, PTY, network, credentials, APIs, persistent state, file access or mutation. Verification is a local simulated state switch, not a GitHub request. Deepening displays a mock contextual Workspace; URL open is a simulated destination, no real navigation. Copy uses browser clipboard if available; otherwise shows a local selectable value. Hover delay, pending verification and context changes approximate the proposed state contract. Real xterm pointer reporting, line mapping, high-frequency output, accessibility/IME and security are production SCs, not proven here.

## Walkthrough
1. Web 1180/1024: hover settings path, choose Files, inspect source and line, switch Claude and choose Permissions, return to picker, close. Click terminal text never routes. Choose explicit Workspace action, return to Terminal.
2. App 390/375: + -> References -> settings -> Files or Claude; Back returns to picker and list; open Workspace explicitly and return. Switch Web -> App -> Web using frame controls.
3. Outside preview choose issue verified/pending/rejected/unknown, disable Claude, switch session, empty or recent fixture. Picker and list reflect current match eligibility. Reset.
4. Hover URL and OSC 8 label; choose URL and simulate explicit external navigation.

## Verification
Static source checks: JS parse (`node --check app.js`), gallery links, source file presence, and 5 deterministic discovery/eligibility assertions. Real Chromium/Playwright verification covers exact CSS pixel dimensions across Web 1180/1024 and App 390/375, narrow 960px horizontal scroll-edge reachability, same-page Web↔App round-trip, product-viewport purity, single-owner header/main checks, App `.sidebar` DOM omission, hover/Picker/View/Capsule/Workspace/fixture/Reset walkthroughs, and Escape dismissal after Back and keyboard `focusin`. Initial Chromium audit on `35b800ad70` (`21cf79a06f`) caught a focus-drop Escape bug (`keydown` bound to `#product` while `render()` replaces `root.innerHTML`) and CSS-hidden App `.sidebar`; both are fixed here. Live Pages exact SHA verification and mock-only evidence are recorded in Issue #4877. No actual device or production fidelity claim; production SCs (`SC-01..10`) and `terminal-io` E2E remain Pending. Shared frame owns true-size viewport controls. Read the immutable commit linked in Issue #4877 for source provenance.
