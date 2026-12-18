chrome_tool!(
    "nession_chrome_scroll",
    "Scroll an authorized Chrome tab by delta_x/delta_y pixels (requires active tab lease).",
    crate::protocol::scroll::WIRE,
    crate::protocol::scroll::v1::ChromeScrollRequestV1,
    crate::protocol::scroll::v1::ChromeScrollResponseV1
);
