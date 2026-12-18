//! Chrome starts this executable through a host manifest launcher.

fn main() -> std::process::ExitCode {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    if nession_chrome_bridge::local::bridge(std::env::args_os().skip(1).collect()).is_ok() {
        return std::process::ExitCode::SUCCESS;
    }

    // Chrome copies stderr into its logs. Never include argv, paths, or input.
    eprintln!("Nession Chrome bridge unavailable or connection rejected");
    std::process::ExitCode::FAILURE
}
