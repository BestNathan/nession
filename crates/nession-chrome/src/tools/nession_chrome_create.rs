chrome_tool!(
    "nession_chrome_create",
    "Create a new Agent-owned managed Chrome instance.",
    crate::protocol::create::WIRE,
    crate::protocol::create::v1::ChromeCreateRequestV1,
    crate::protocol::create::v1::ChromeCreateResponseV1
);
