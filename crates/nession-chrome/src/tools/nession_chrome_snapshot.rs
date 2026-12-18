chrome_tool!(
    "nession_chrome_snapshot",
    "Read a structured, password-redacted accessibility snapshot with stable element refs.",
    crate::protocol::snapshot::WIRE,
    crate::protocol::snapshot::v1::ChromeSnapshotRequestV1,
    crate::protocol::snapshot::v1::ChromeSnapshotResponseV1
);
