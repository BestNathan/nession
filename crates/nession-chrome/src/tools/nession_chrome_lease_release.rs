chrome_tool!(
    "nession_chrome_lease_release",
    "Release an active interactive control lease on a Chrome tab.",
    crate::protocol::lease_release::WIRE,
    crate::protocol::lease_release::v1::ChromeLeaseReleaseRequestV1,
    crate::protocol::lease_release::v1::ChromeLeaseReleaseResponseV1
);
