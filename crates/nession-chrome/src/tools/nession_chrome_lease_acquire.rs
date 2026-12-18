chrome_tool!(
    "nession_chrome_lease_acquire",
    "Acquire or explicitly take over the exclusive interactive control lease on a Chrome tab.",
    crate::protocol::lease_acquire::WIRE,
    crate::protocol::lease_acquire::v1::ChromeLeaseAcquireRequestV1,
    crate::protocol::lease_acquire::v1::ChromeLeaseAcquireResponseV1
);
