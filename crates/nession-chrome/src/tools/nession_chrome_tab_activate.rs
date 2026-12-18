chrome_tool!(
    "nession_chrome_tab_activate",
    "Activate (focus) an authorized Chrome tab.",
    crate::protocol::tab_activate::WIRE,
    crate::protocol::tab_activate::v1::ChromeTabActivateRequestV1,
    crate::protocol::tab_activate::v1::ChromeTabActivateResponseV1
);
