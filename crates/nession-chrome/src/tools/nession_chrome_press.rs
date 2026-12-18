chrome_tool!(
    "nession_chrome_press",
    "Press a keyboard key in an authorized Chrome tab (requires active tab lease).",
    crate::protocol::press::WIRE,
    crate::protocol::press::v1::ChromePressRequestV1,
    crate::protocol::press::v1::ChromePressResponseV1
);
