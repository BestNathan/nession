chrome_tool!(
    "nession_chrome_stop",
    "Stop a managed Chrome instance.",
    crate::protocol::stop::WIRE,
    crate::protocol::stop::v1::ChromeStopRequestV1,
    crate::protocol::stop::v1::ChromeStopResponseV1
);
