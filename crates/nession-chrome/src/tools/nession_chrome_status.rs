chrome_tool!(
    "nession_chrome_status",
    "Inspect status, capabilities, and instance identity of a Chrome instance.",
    crate::protocol::status::WIRE,
    crate::protocol::status::v1::ChromeStatusRequestV1,
    crate::protocol::status::v1::ChromeStatusResponseV1
);
