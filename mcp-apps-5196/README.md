# Read-only workspace in an MCP host

[Requirement #5196](https://github.com/BestNathan/nession/issues/5196)

The host opens the view for the tool it invoked. Inside the embedded surface, one contextual header owns navigation and refresh. Agent registry rows lead to one explicitly scoped Session list. A Session row opens a snapshot only with exact instance identity. Back restores the parent view. Review whether the user can retain context during this round trip, and whether stale output is recognizable at narrow widths.

This is a candidate embedded composition. The host owns conversation chrome, display mode and viewport. Nession's existing Web/App shells are outside this surface. Baseline is main `e2cfefe8d9a333f4cc85cebdbe96af453ffe5958`, specifically the product model, visual language, generated Web semantic colors and read-only capture contract in `docs/architecture/mcp.md`. The mock uses static HTML and system fonts. There is no shipped embedded view for side-by-side comparison.

Use the external Entry and Response controls to choose initial scope, empty or unreachable lists, text-only or image-only capture, and a transient or replaced-instance refresh failure. Keyboard users can tab through the header, rows, and capture controls. The shared frame exposes 820, 520, 390 and 375 CSS px widths and a reset. The product uses a single navigation header at each depth.

Data, screen PNG, host lifecycle and tool responses are deterministic fixtures. Navigation and rendering run locally in the browser. All state is in memory. There is no model inference, real protocol exchange, backend I/O, live terminal, or persistent state. Fullscreen support, SDK behavior, authorization and production acceptance remain for production verification.

## Prototype verification

Serve the prototype branch locally with `python3 -m http.server 18596 --bind 127.0.0.1` and open `/mcp-apps-5196/`. The review-page walkthrough covers the primary path. Use the Attachment filter with a search query, enter an Agent row with the keyboard, and try both failed refresh responses. In a 600 CSS px review browser, select Expanded 820 and scroll the review stage to both ends before switching back to Narrow 390.

Local Playwright on Chromium 151.0.7922.34 measured the product at 820 → 520 → 390 → 375 → 820 CSS px, checked internal search layout at each width, and reached both stage edges with a 600 CSS px review browser. The run exercised all direct entries, keyboard entry and heading focus, scoped navigation and Back, search/filter, exact-identity gating, PNG decode and text/history, successful refresh, retained text after timeout, replacement fencing, unreachable versus empty, text-only and image-only, and reset. It checked for page/console errors and cross-origin requests. These observations apply to the mock.
