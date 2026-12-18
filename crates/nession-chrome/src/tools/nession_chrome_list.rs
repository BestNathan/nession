chrome_tool!(
    "nession_chrome_list",
    "List Chrome instances managed by or paired with the target Agent.",
    crate::protocol::list::WIRE,
    crate::protocol::list::v1::ChromeListRequestV1,
    crate::protocol::list::v1::ChromeListResponseV1
);
