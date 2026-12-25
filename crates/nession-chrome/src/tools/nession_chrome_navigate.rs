chrome_tool!(
    "nession_chrome_navigate",
    "Navigate an authorized Chrome tab to an http/https URL (requires active tab lease). See skill://nession-chrome/references/workflow.md.",
    crate::protocol::navigate::WIRE,
    crate::protocol::navigate::v1::ChromeNavigateRequestV1,
    crate::protocol::navigate::v1::ChromeNavigateResponseV1
);
