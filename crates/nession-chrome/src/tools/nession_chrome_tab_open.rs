chrome_tool!(
    "nession_chrome_tab_open",
    "Open a new http/https tab in a managed Chrome instance.",
    crate::protocol::tab_open::WIRE,
    crate::protocol::tab_open::v1::ChromeTabOpenRequestV1,
    crate::protocol::tab_open::v1::ChromeTabOpenResponseV1
);
