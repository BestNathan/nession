chrome_tool!(
    "nession_chrome_select_option",
    "Select an option on a native HTML <select> element ref inside an authorized Chrome tab without opening an OS popup (requires active tab lease).",
    crate::protocol::select_option::WIRE,
    crate::protocol::select_option::v1::ChromeSelectOptionRequestV1,
    crate::protocol::select_option::v1::ChromeSelectOptionResponseV1
);
