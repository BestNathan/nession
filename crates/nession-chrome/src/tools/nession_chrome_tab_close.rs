chrome_tool!(
    "nession_chrome_tab_close",
    "Close a tab in a managed Chrome instance (requires active tab lease).",
    crate::protocol::tab_close::WIRE,
    crate::protocol::tab_close::v1::ChromeTabCloseRequestV1,
    crate::protocol::tab_close::v1::ChromeTabCloseResponseV1
);
