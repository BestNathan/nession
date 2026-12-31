chrome_tool!(
    "nession_chrome_stop",
    "Stop a managed Chrome instance. Pass expected_instance_id from nession_chrome_status when the instance is running (omitting it on a running instance returns stale/chrome_instance_generation_changed; omit only when already stopped).",
    crate::protocol::stop::WIRE,
    crate::protocol::stop::v1::ChromeStopRequestV1,
    crate::protocol::stop::v1::ChromeStopResponseV1
);
