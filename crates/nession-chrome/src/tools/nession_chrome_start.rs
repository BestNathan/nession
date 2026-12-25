chrome_tool!(
    "nession_chrome_start",
    "Start a managed Chrome instance. See skill://nession-chrome/SKILL.md.",
    crate::protocol::start::WIRE,
    crate::protocol::start::v1::ChromeStartRequestV1,
    crate::protocol::start::v1::ChromeStartResponseV1
);
