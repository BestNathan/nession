//! Owned native TTY adapter and RAII termios/mode restoration (`#4695` Phase 1).
//!
//! [`RawTerminal`] validates that stdin/stdout are a real TTY and that the
//! initial geometry is non-zero before touching terminal state. On Unix it
//! snapshots the original `libc::termios` and constructs the RAII guard
//! *before* applying raw mode or entering the alternate screen, so even a
//! partial initialization failure restores every mode this guard touched.
//!
//! Mouse capture and bracketed paste modes are **not** enabled unconditionally:
//! the remote terminal/TUI owns those host-emulator modes.

use std::io::{self, Write};

use anyhow::{bail, Context, Result};
use crossterm::{
    cursor, execute,
    terminal::{self, EnterAlternateScreen, LeaveAlternateScreen},
};
use tracing::{debug, warn};

/// Validated non-zero terminal dimensions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TtySize {
    pub cols: u16,
    pub rows: u16,
}

impl TtySize {
    /// Validate that dimensions are usable for a terminal session.
    pub fn validate(cols: u16, rows: u16) -> Result<Self> {
        if cols == 0 || rows == 0 {
            bail!(
                "invalid local terminal geometry ({cols}x{rows}): columns and rows must both be > 0"
            );
        }
        Ok(Self { cols, rows })
    }
}

/// RAII guard that enters raw mode + alternate screen and unconditionally
/// restores the saved termios and owned terminal modes on drop or deactivate.
pub struct RawTerminal {
    #[cfg(unix)]
    saved_termios: Option<libc::termios>,
    raw_mode_enabled: bool,
    alt_screen_entered: bool,
    active: bool,
}

impl RawTerminal {
    /// Verify stdin/stdout are a TTY and return validated dimensions without
    /// mutating terminal modes.
    pub fn validate_tty_and_size() -> Result<TtySize> {
        Self::ensure_tty()?;
        let (cols, rows) = Self::size()?;
        TtySize::validate(cols, rows)
    }

    /// Verify that stdin and stdout are attached to a terminal.
    pub fn ensure_tty() -> Result<()> {
        #[cfg(unix)]
        {
            // SAFETY: `isatty` is a thread-safe POSIX query on standard file descriptors.
            let stdin_tty = unsafe { libc::isatty(libc::STDIN_FILENO) == 1 };
            let stdout_tty = unsafe { libc::isatty(libc::STDOUT_FILENO) == 1 };
            if !stdin_tty || !stdout_tty {
                bail!(
                    "standard input/output is not a TTY (stdin_tty={stdin_tty}, stdout_tty={stdout_tty}); \
                     `nession sessions attach` requires an interactive terminal"
                );
            }
            Ok(())
        }
        #[cfg(not(unix))]
        {
            use std::io::IsTerminal;
            if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
                bail!(
                    "standard input/output is not a TTY; \
                     `nession sessions attach` requires an interactive terminal"
                );
            }
            Ok(())
        }
    }

    /// Enter raw mode and switch to the alternate screen buffer.
    ///
    /// Guard state is recorded *before* each mutation so a failure mid-setup
    /// still unwinds and restores any already-applied mode on `Drop`.
    pub fn enter() -> Result<Self> {
        Self::validate_tty_and_size()?;

        #[cfg(unix)]
        {
            let mut original = std::mem::MaybeUninit::<libc::termios>::uninit();
            // SAFETY: `tcgetattr` initializes `original` on success (return 0).
            if unsafe { libc::tcgetattr(libc::STDIN_FILENO, original.as_mut_ptr()) } != 0 {
                return Err(io::Error::last_os_error())
                    .context("tcgetattr(STDIN_FILENO) failed — cannot snapshot terminal modes");
            }
            // SAFETY: initialized by `tcgetattr` above.
            let saved = unsafe { original.assume_init() };

            // Construct the guard BEFORE mutating termios or writing escape sequences
            // so partial initialization failures always restore on drop.
            let mut guard = Self {
                saved_termios: Some(saved),
                raw_mode_enabled: false,
                alt_screen_entered: false,
                active: true,
            };

            let mut raw = saved;
            // SAFETY: `cfmakeraw` mutates only the local `termios` struct.
            unsafe { libc::cfmakeraw(&mut raw) };
            // Blocking read returns as soon as 1 byte is available.
            raw.c_cc[libc::VMIN] = 1;
            raw.c_cc[libc::VTIME] = 0;

            // SAFETY: `raw` is a valid termios struct derived from `tcgetattr`.
            if unsafe { libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, &raw) } != 0 {
                return Err(io::Error::last_os_error())
                    .context("tcsetattr(STDIN_FILENO, TCSANOW) failed while entering raw mode");
            }
            guard.raw_mode_enabled = true;

            let mut stdout = io::stdout();
            execute!(stdout, EnterAlternateScreen)
                .context("failed to enter alternate screen buffer")?;
            stdout
                .flush()
                .context("failed to flush alternate screen setup")?;
            guard.alt_screen_entered = true;

            debug!("native raw terminal mode entered (mouse capture left to remote session)");
            Ok(guard)
        }

        #[cfg(not(unix))]
        {
            let mut guard = Self {
                raw_mode_enabled: false,
                alt_screen_entered: false,
                active: true,
            };
            terminal::enable_raw_mode().context("enable_raw_mode failed — is stdin a TTY?")?;
            guard.raw_mode_enabled = true;

            let mut stdout = io::stdout();
            execute!(stdout, EnterAlternateScreen)
                .context("failed to enter alternate screen buffer")?;
            stdout
                .flush()
                .context("failed to flush alternate screen setup")?;
            guard.alt_screen_entered = true;

            debug!("raw terminal mode entered");
            Ok(guard)
        }
    }

    /// Query the current terminal size `(cols, rows)`.
    pub fn size() -> Result<(u16, u16)> {
        #[cfg(unix)]
        {
            let mut ws = std::mem::MaybeUninit::<libc::winsize>::zeroed();
            // Try stdout first, then stdin — matches standard Unix TTY tools.
            // SAFETY: `TIOCGWINSZ` writes a `libc::winsize` struct.
            let rc = unsafe { libc::ioctl(libc::STDOUT_FILENO, libc::TIOCGWINSZ, ws.as_mut_ptr()) };
            if rc == 0 {
                let ws = unsafe { ws.assume_init() };
                if ws.ws_col > 0 && ws.ws_row > 0 {
                    return Ok((ws.ws_col, ws.ws_row));
                }
            }
            let rc_in =
                unsafe { libc::ioctl(libc::STDIN_FILENO, libc::TIOCGWINSZ, ws.as_mut_ptr()) };
            if rc_in == 0 {
                let ws = unsafe { ws.assume_init() };
                if ws.ws_col > 0 && ws.ws_row > 0 {
                    return Ok((ws.ws_col, ws.ws_row));
                }
            }
            terminal::size().context("terminal::size failed")
        }
        #[cfg(not(unix))]
        {
            terminal::size().context("terminal::size failed")
        }
    }

    /// Manually deactivate the guard now so subsequent `Drop` is a no-op.
    ///
    /// Call this *after* stopping the input reader and stdout writer, and
    /// *before* printing any post-session diagnostic on the normal screen.
    pub fn deactivate(&mut self) {
        if self.active {
            self.restore();
        }
    }

    fn restore(&mut self) {
        self.active = false;
        let mut stdout = io::stdout();
        if self.alt_screen_entered {
            self.alt_screen_entered = false;
            if let Err(e) = execute!(stdout, LeaveAlternateScreen, cursor::Show) {
                warn!("failed to leave alternate screen on exit: {e}");
            }
            let _ = stdout.flush();
        }
        if self.raw_mode_enabled {
            self.raw_mode_enabled = false;
            #[cfg(unix)]
            {
                if let Some(saved) = self.saved_termios.take() {
                    // SAFETY: `saved` was obtained from `tcgetattr` on STDIN_FILENO.
                    if unsafe { libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, &saved) } != 0 {
                        warn!(
                            "failed to restore termios on exit: {}",
                            io::Error::last_os_error()
                        );
                    }
                }
            }
            #[cfg(not(unix))]
            {
                if let Err(e) = terminal::disable_raw_mode() {
                    warn!("failed to disable raw mode on exit: {e}");
                }
            }
        }
        debug!("raw terminal mode restored");
    }
}

impl Drop for RawTerminal {
    fn drop(&mut self) {
        if self.active {
            self.restore();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tty_size_rejects_zero_dimensions() {
        assert!(TtySize::validate(0, 24).is_err());
        assert!(TtySize::validate(80, 0).is_err());
        assert!(TtySize::validate(0, 0).is_err());
        assert_eq!(
            TtySize::validate(120, 40).unwrap(),
            TtySize {
                cols: 120,
                rows: 40
            }
        );
    }

    #[test]
    fn partial_setup_guard_does_not_panic_on_drop() {
        let mut guard = RawTerminal {
            #[cfg(unix)]
            saved_termios: None,
            raw_mode_enabled: false,
            alt_screen_entered: false,
            active: true,
        };
        guard.deactivate();
        assert!(!guard.active);
    }
}
