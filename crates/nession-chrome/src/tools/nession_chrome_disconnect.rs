chrome_tool!(
    "nession_chrome_disconnect",
    "Disconnect a paired external Chrome extension instance without closing the user's browser.",
    crate::protocol::disconnect::WIRE,
    crate::protocol::disconnect::v1::ChromeDisconnectRequestV1,
    crate::protocol::disconnect::v1::ChromeDisconnectResponseV1
);
