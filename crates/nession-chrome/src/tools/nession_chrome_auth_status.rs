chrome_tool!(
    "nession_chrome_auth_status",
    "Read synced remote browser-control readiness, default profile flag, owned background tab count, and optional domain allowlist settings for a paired external Chrome profile. Never returns cookies, passwords, or private existing tabs.",
    crate::protocol::auth_status::WIRE,
    crate::protocol::auth_status::v1::ChromeAuthStatusRequestV1,
    crate::protocol::auth_status::v1::ChromeAuthStatusResponseV1
);
