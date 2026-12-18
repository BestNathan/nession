chrome_tool!(
    "nession_chrome_tabs",
    "List authorized tabs for a running Chrome instance.",
    crate::protocol::tabs::WIRE,
    crate::protocol::tabs::v1::ChromeTabsRequestV1,
    crate::protocol::tabs::v1::ChromeTabsResponseV1
);
