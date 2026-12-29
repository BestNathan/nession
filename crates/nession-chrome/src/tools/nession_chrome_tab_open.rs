chrome_tool!(
    "nession_chrome_tab_open",
    "Open a new http/https tab in a managed Chrome instance or an inactive background owned tab (max 8) in a paired external Chrome profile when remote access is enabled in the extension popup (subject to its optional domain allowlist).",
    crate::protocol::tab_open::WIRE,
    crate::protocol::tab_open::v1::ChromeTabOpenRequestV1,
    crate::protocol::tab_open::v1::ChromeTabOpenResponseV1
);
