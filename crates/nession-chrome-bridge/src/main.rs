//! Chrome starts this executable through a host manifest launcher.

#[cfg(any(target_os = "linux", target_os = "macos"))]
mod local;

fn main() -> std::process::ExitCode {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    if local::bridge().is_ok() {
        return std::process::ExitCode::SUCCESS;
    }

    // Chrome copies stderr into its logs. Never include argv, paths, or input.
    eprintln!("Nession Chrome bridge unavailable or connection rejected");
    std::process::ExitCode::FAILURE
}
