chrome_tool!(
    "nession_chrome_click",
    "Click a target element ref or viewport coordinate in an authorized Chrome tab (requires active tab lease).",
    crate::protocol::click::WIRE,
    crate::protocol::click::v1::ChromeClickRequestV1,
    crate::protocol::click::v1::ChromeClickResponseV1
);
