chrome_tool!(
    "nession_chrome_auth_status",
    "Read remote browser-level authorization status, persistent origin policies, pending requests, and sanitized audit entries for a paired external Chrome profile. Never returns cookies, passwords, or private existing tabs.",
    crate::protocol::auth_status::WIRE,
    crate::protocol::auth_status::v1::ChromeAuthStatusRequestV1,
    crate::protocol::auth_status::v1::ChromeAuthStatusResponseV1
);
