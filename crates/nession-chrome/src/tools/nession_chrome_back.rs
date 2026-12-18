chrome_tool!(
    "nession_chrome_back",
    "Navigate backward in tab history (requires active tab lease).",
    crate::protocol::back::WIRE,
    crate::protocol::back::v1::ChromeBackRequestV1,
    crate::protocol::back::v1::ChromeBackResponseV1
);
