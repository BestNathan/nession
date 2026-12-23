# Session attention — #5658
[Requirement](https://github.com/BestNathan/nession/issues/5658) · [Event foundation #5581](https://github.com/BestNathan/nession/issues/5581)

## Scenario and fidelity contract
Source baseline (Git blob SHA): main Sidebar.tsx c6ba1ce9f3b4a2254c9fb283be8d58a14371b7f5, staging Sidebar.tsx 8073060cf30976dafb424bf83c670697d64e3c96, main SessionListHeader.tsx 00288adc7a4d09ac51ef26f9ac4dc6683fbfa488, staging 26dce62bf1144c2939fc3a3cbed733d6874b7c17; main SessionItem.tsx f04d2346609f5039fb3af84bf73b0e034e06cb9e; generated web.css ee6a33eeb9416c30d64002df2c1d70b203f80b43. Main already has Project/Agent/Agent status facets and grouped views; staging and App have legacy connection filter. Reuse those owners, not another navigation system. Activity working/idle/unknown + input_required is existing transient provider projection (#3804); #5581 durable request events are separate, do not infer completion or human request from inactivity. Existing attachment dimension remains separate.

Web navigation crop: WebLayout → Sidebar and adjacent current-work context; App Sessions layer → selection → current-work context → Sessions. Candidate adds project context scope (All projects is valid, unrelated Project detail remains sibling), independent attention region, multi-select filters and current session hint. The crop approximates navigation and a request detail landing, not xterm, capsule, real Project detail, gesture mechanics, or full Workspace. No full product IA/pixel parity claim. Existing product actions unrelated to scenario omitted. Shared frame at true CSS sizes 1180/1024/390/375; synthetic data only. No external APIs, credentials or real approvals. Fixture controls outside viewport. Local storage simulates per-project user filter preferences; no actual server persistence. Request states simulate authoritative source confirmation only; disconnected snapshot retains pending requests. 

Critical path: select project scope → filter status/workload/Agent → confirm attention unaffected → open exact instance → acknowledge (still pending) → simulate source confirmation one at a time → queue drops only after last → disconnect/reconnect and confirm stale queue → switch scope/return → App selection and Back → Web return. Urgent then longest waiting; deterministic identity tie. Unsupported execution state unknown. Offline last-known request remains visible. Status filters are presentation facets, not state mutation. Project counts count distinct sessions, request count separate. 

## Compact anchored filter popover
Web and App use a non-modal popover anchored to Filters, 280px wide and at most 360px high, clamped to product bounds. No backdrop, focus trap or background inertness. Web prefers right placement; App uses adjacent below/above placement. Outside click, trigger, Done and Escape dismiss; ordinary filters apply immediately and persist per project. Attention remains independent. Sidebar scrolling dismisses the popover. Production should reuse existing Popover primitives.

## Verification
Local state smoke and hosted manifest/browser evidence are recorded in #5658. Production Acceptance not claimed.

