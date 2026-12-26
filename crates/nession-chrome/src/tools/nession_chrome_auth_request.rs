chrome_tool!(
    "nession_chrome_auth_request",
    "Request remote human authorization to open an inactive background tab for one normalized http/https origin on a paired external Chrome profile. Returns already-authorized, denied-previously, or pending with a handoff path; never self-approves or bypasses Chrome permissions.",
    crate::protocol::auth_request::WIRE,
    crate::protocol::auth_request::v1::ChromeAuthRequestRequestV1,
    crate::protocol::auth_request::v1::ChromeAuthRequestResponseV1
);
