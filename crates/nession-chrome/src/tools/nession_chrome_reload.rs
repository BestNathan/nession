chrome_tool!(
    "nession_chrome_reload",
    "Reload an authorized Chrome tab (requires active tab lease).",
    crate::protocol::reload::WIRE,
    crate::protocol::reload::v1::ChromeReloadRequestV1,
    crate::protocol::reload::v1::ChromeReloadResponseV1
);
