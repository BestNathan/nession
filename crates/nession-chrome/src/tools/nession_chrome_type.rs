chrome_tool!(
    "nession_chrome_type",
    "Type text into a target element ref or focused field in an authorized Chrome tab (requires active tab lease).",
    crate::protocol::type_text::WIRE,
    crate::protocol::type_text::v1::ChromeTypeRequestV1,
    crate::protocol::type_text::v1::ChromeTypeResponseV1
);
