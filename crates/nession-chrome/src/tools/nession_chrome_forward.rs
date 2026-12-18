chrome_tool!(
    "nession_chrome_forward",
    "Navigate forward in tab history (requires active tab lease).",
    crate::protocol::forward::WIRE,
    crate::protocol::forward::v1::ChromeForwardRequestV1,
    crate::protocol::forward::v1::ChromeForwardResponseV1
);
