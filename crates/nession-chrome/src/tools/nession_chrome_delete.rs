chrome_tool!(
    "nession_chrome_delete",
    "Delete a stopped managed Chrome instance and its private profile.",
    crate::protocol::delete::WIRE,
    crate::protocol::delete::v1::ChromeDeleteRequestV1,
    crate::protocol::delete::v1::ChromeDeleteResponseV1
);
