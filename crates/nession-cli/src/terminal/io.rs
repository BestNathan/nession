//! Bounded, single-worker native TTY input reader and stdout writer (`#4695` Phase 1).
//!
//! - [`RawInputReader`]: owns exactly **one** OS reader thread for the entire
//!   attach lifetime. On Unix it polls `(stdin_fd, wake_pipe_read_fd)` via
//!   `libc::poll` so teardown wakes instantaneously (0 ms latency) without ever
//!   spawning per-select tasks or leaving orphan readers behind.
//! - [`BoundedStdoutWriter`]: owns **one** dedicated ordered writer thread fed
//!   by a bounded channel with an explicit byte budget and write timeout, so
//!   slow/blocked local TTY writes never stall network heartbeats or control
//!   lanes, and fail explicitly rather than silently truncating.

use std::io::{self, Write};
use std::sync::{
    atomic::{AtomicBool, AtomicUsize, Ordering},
    Arc,
};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use anyhow::{anyhow, bail, Result};
use tokio::sync::mpsc;
use tracing::warn;

/// Maximum queued raw input chunks between the OS reader thread and the async loop.
pub const INPUT_QUEUE_CHUNKS: usize = 64;
/// Maximum queued stdout output chunks between the async loop and the OS writer thread.
pub const OUTPUT_QUEUE_CHUNKS: usize = 256;
/// Maximum queued stdout bytes before backpressure triggers.
pub const OUTPUT_QUEUE_MAX_BYTES: usize = 2 * 1024 * 1024;
/// Maximum time the async loop waits for a stalled stdout writer before failing explicitly.
pub const OUTPUT_BACKPRESSURE_TIMEOUT: Duration = Duration::from_secs(5);
/// Size of one raw `read(2)` chunk from stdin.
const READ_CHUNK_BYTES: usize = 4096;

/// Event produced by [`RawInputReader`].
#[derive(Debug)]
pub enum RawInputEvent {
    /// Raw bytes read from the TTY in exact arrival order.
    Bytes(Vec<u8>),
    /// Stdin reached EOF (`read` returned 0).
    Eof,
    /// Unrecoverable OS read error.
    Error(io::Error),
}

/// Sole raw-byte input reader for one terminal session lifetime.
pub struct RawInputReader {
    rx: mpsc::Receiver<RawInputEvent>,
    stop: Arc<AtomicBool>,
    #[cfg(unix)]
    wake_write_fd: Option<libc::c_int>,
    worker: Option<JoinHandle<()>>,
}

impl RawInputReader {
    /// Start the dedicated stdin raw-byte reader thread.
    #[cfg(unix)]
    pub fn start_stdin() -> io::Result<Self> {
        Self::start_unix_fd(libc::STDIN_FILENO)
    }

    /// Start a dedicated raw-byte reader thread polling any Unix file descriptor.
    #[cfg(unix)]
    pub fn start_unix_fd(fd: libc::c_int) -> io::Result<Self> {
        let mut pipe_fds = [0 as libc::c_int; 2];
        // SAFETY: `pipe` initializes the two-element fd array on success.
        if unsafe { libc::pipe(pipe_fds.as_mut_ptr()) } != 0 {
            return Err(io::Error::last_os_error());
        }
        let wake_read_fd = pipe_fds[0];
        let wake_write_fd = pipe_fds[1];

        // Make both pipe ends non-blocking so signalling/draining never blocks.
        for &pfd in &[wake_read_fd, wake_write_fd] {
            // SAFETY: valid fd returned by `pipe`.
            unsafe {
                let flags = libc::fcntl(pfd, libc::F_GETFL);
                if flags >= 0 {
                    libc::fcntl(pfd, libc::F_SETFL, flags | libc::O_NONBLOCK);
                }
            }
        }

        let (tx, rx) = mpsc::channel(INPUT_QUEUE_CHUNKS);
        let stop = Arc::new(AtomicBool::new(false));
        let worker_stop = Arc::clone(&stop);

        let worker = thread::Builder::new()
            .name("terminal-input-reader".into())
            .spawn(move || {
                let mut buf = [0u8; READ_CHUNK_BYTES];
                let mut pfds = [
                    libc::pollfd {
                        fd,
                        events: libc::POLLIN,
                        revents: 0,
                    },
                    libc::pollfd {
                        fd: wake_read_fd,
                        events: libc::POLLIN,
                        revents: 0,
                    },
                ];

                while !worker_stop.load(Ordering::Acquire) && !tx.is_closed() {
                    pfds[0].revents = 0;
                    pfds[1].revents = 0;

                    // SAFETY: `pfds` points to 2 valid `pollfd` entries.
                    let rc = unsafe { libc::poll(pfds.as_mut_ptr(), 2, 100) };
                    if rc < 0 {
                        let err = io::Error::last_os_error();
                        if err.kind() == io::ErrorKind::Interrupted {
                            continue;
                        }
                        let _ = tx.blocking_send(RawInputEvent::Error(err));
                        break;
                    }
                    if rc == 0 {
                        continue;
                    }
                    if worker_stop.load(Ordering::Acquire) || (pfds[1].revents & libc::POLLIN) != 0
                    {
                        break;
                    }
                    if (pfds[0].revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR)) != 0 {
                        // SAFETY: `buf` is a valid writable byte slice of `READ_CHUNK_BYTES`.
                        let n = unsafe {
                            libc::read(fd, buf.as_mut_ptr().cast::<libc::c_void>(), buf.len())
                        };
                        if n > 0 {
                            let Some(chunk) = buf.get(..n.cast_unsigned()).map(ToOwned::to_owned)
                            else {
                                break;
                            };
                            if tx.blocking_send(RawInputEvent::Bytes(chunk)).is_err() {
                                break;
                            }
                        } else if n == 0 {
                            let _ = tx.blocking_send(RawInputEvent::Eof);
                            break;
                        } else {
                            let err = io::Error::last_os_error();
                            if err.kind() == io::ErrorKind::Interrupted
                                || err.kind() == io::ErrorKind::WouldBlock
                            {
                                continue;
                            }
                            let _ = tx.blocking_send(RawInputEvent::Error(err));
                            break;
                        }
                    } else if (pfds[0].revents & libc::POLLNVAL) != 0 {
                        let _ = tx.blocking_send(RawInputEvent::Error(io::Error::new(
                            io::ErrorKind::InvalidInput,
                            "stdin file descriptor closed or invalid",
                        )));
                        break;
                    }
                }

                // SAFETY: `wake_read_fd` is owned exclusively by this worker thread.
                unsafe {
                    libc::close(wake_read_fd);
                }
            })?;

        Ok(Self {
            rx,
            stop,
            wake_write_fd: Some(wake_write_fd),
            worker: Some(worker),
        })
    }

    #[cfg(not(unix))]
    pub fn start_stdin() -> io::Result<Self> {
        use std::io::Read;
        let (tx, rx) = mpsc::channel(INPUT_QUEUE_CHUNKS);
        let stop = Arc::new(AtomicBool::new(false));
        let worker_stop = Arc::clone(&stop);
        let worker = thread::Builder::new()
            .name("terminal-input-reader".into())
            .spawn(move || {
                let mut stdin = io::stdin();
                let mut buf = [0u8; READ_CHUNK_BYTES];
                while !worker_stop.load(Ordering::Acquire) && !tx.is_closed() {
                    match stdin.read(&mut buf) {
                        Ok(0) => {
                            let _ = tx.blocking_send(RawInputEvent::Eof);
                            break;
                        }
                        Ok(n) => {
                            if tx
                                .blocking_send(RawInputEvent::Bytes(buf[..n].to_vec()))
                                .is_err()
                            {
                                break;
                            }
                        }
                        Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                        Err(err) => {
                            let _ = tx.blocking_send(RawInputEvent::Error(err));
                            break;
                        }
                    }
                }
            })?;
        Ok(Self {
            rx,
            stop,
            worker: Some(worker),
        })
    }

    /// Receive the next raw input event.
    pub async fn recv(&mut self) -> Option<RawInputEvent> {
        self.rx.recv().await
    }

    /// Stop and join the reader thread explicitly (also performed on `Drop`).
    pub fn shutdown(&mut self) {
        self.stop.store(true, Ordering::Release);
        self.rx.close();
        #[cfg(unix)]
        if let Some(wfd) = self.wake_write_fd.take() {
            let byte: [u8; 1] = [1];
            // SAFETY: non-blocking write to our own wake pipe, then close.
            unsafe {
                let _ = libc::write(wfd, byte.as_ptr().cast::<libc::c_void>(), 1);
                libc::close(wfd);
            }
        }
        if let Some(worker) = self.worker.take() {
            if worker.join().is_err() {
                warn!("terminal input reader thread panicked");
            }
        }
    }
}

impl Drop for RawInputReader {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Ordered, bounded stdout writer running on a dedicated OS thread.
pub struct BoundedStdoutWriter {
    tx: Option<mpsc::Sender<Vec<u8>>>,
    queued_bytes: Arc<AtomicUsize>,
    max_bytes: usize,
    backpressure_timeout: Duration,
    failed: Arc<AtomicBool>,
    error_rx: mpsc::Receiver<io::Error>,
    worker: Option<JoinHandle<()>>,
}

impl BoundedStdoutWriter {
    /// Start a writer targeting the process's real stdout.
    pub fn start_stdout() -> io::Result<Self> {
        Self::start_with_sink(
            io::stdout(),
            OUTPUT_QUEUE_CHUNKS,
            OUTPUT_QUEUE_MAX_BYTES,
            OUTPUT_BACKPRESSURE_TIMEOUT,
        )
    }

    /// Start a writer targeting any `Write + Send + 'static` sink with explicit
    /// queue and backpressure bounds (used by both production stdout and fault tests).
    pub fn start_with_sink<W: Write + Send + 'static>(
        mut sink: W,
        chunk_capacity: usize,
        max_bytes: usize,
        backpressure_timeout: Duration,
    ) -> io::Result<Self> {
        let (tx, mut rx) = mpsc::channel::<Vec<u8>>(chunk_capacity.max(1));
        let (err_tx, error_rx) = mpsc::channel::<io::Error>(1);
        let queued_bytes = Arc::new(AtomicUsize::new(0));
        let worker_queued = Arc::clone(&queued_bytes);
        let failed = Arc::new(AtomicBool::new(false));
        let worker_failed = Arc::clone(&failed);

        let worker = thread::Builder::new()
            .name("terminal-stdout-writer".into())
            .spawn(move || {
                while let Some(chunk) = rx.blocking_recv() {
                    let len = chunk.len();
                    let write_res = write_all_retry(&mut sink, &chunk).and_then(|()| sink.flush());
                    worker_queued.fetch_sub(len, Ordering::AcqRel);
                    if let Err(err) = write_res {
                        worker_failed.store(true, Ordering::Release);
                        let _ = err_tx.try_send(err);
                        break;
                    }
                }
            })?;

        Ok(Self {
            tx: Some(tx),
            queued_bytes,
            max_bytes: max_bytes.max(1),
            backpressure_timeout,
            failed,
            error_rx,
            worker: Some(worker),
        })
    }

    /// Enqueue bytes for ordered write. Fails explicitly if the writer failed
    /// or if backpressure exceeds `backpressure_timeout`.
    pub async fn write(&mut self, data: Vec<u8>) -> Result<()> {
        if data.is_empty() {
            return Ok(());
        }
        if self.failed.load(Ordering::Acquire) {
            if let Ok(err) = self.error_rx.try_recv() {
                return Err(anyhow!("local TTY write failed: {err}"));
            }
            bail!("local TTY writer stopped after an I/O error");
        }

        let len = data.len();
        let deadline = tokio::time::Instant::now() + self.backpressure_timeout;

        // Enforce byte-level cap in addition to chunk-level mpsc capacity.
        while self.queued_bytes.load(Ordering::Acquire) + len > self.max_bytes
            && self.queued_bytes.load(Ordering::Acquire) > 0
        {
            if self.failed.load(Ordering::Acquire) {
                if let Ok(err) = self.error_rx.try_recv() {
                    return Err(anyhow!("local TTY write failed: {err}"));
                }
                bail!("local TTY writer stopped after an I/O error");
            }
            if tokio::time::Instant::now() >= deadline {
                bail!(
                    "local TTY output backpressure timeout ({:?}, {} bytes queued): refusing silent truncation",
                    self.backpressure_timeout,
                    self.queued_bytes.load(Ordering::Acquire)
                );
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }

        let Some(tx) = self.tx.as_ref() else {
            bail!("local TTY writer is already shut down");
        };

        self.queued_bytes.fetch_add(len, Ordering::AcqRel);
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        match tokio::time::timeout(remaining, tx.send(data)).await {
            Ok(Ok(())) => Ok(()),
            Ok(Err(_)) => {
                self.queued_bytes.fetch_sub(len, Ordering::AcqRel);
                if let Ok(err) = self.error_rx.try_recv() {
                    return Err(anyhow!("local TTY write failed: {err}"));
                }
                bail!("local TTY writer channel closed")
            }
            Err(_) => {
                self.queued_bytes.fetch_sub(len, Ordering::AcqRel);
                bail!(
                    "local TTY output backpressure timeout ({:?}): refusing silent truncation",
                    self.backpressure_timeout
                )
            }
        }
    }

    /// Close the writer queue and wait for the writer thread to finish before
    /// restoring terminal modes.
    pub fn shutdown(&mut self) {
        self.tx.take();
        if let Some(worker) = self.worker.take() {
            if worker.join().is_err() {
                warn!("terminal stdout writer thread panicked");
            }
        }
    }
}

impl Drop for BoundedStdoutWriter {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn write_all_retry<W: Write>(sink: &mut W, mut slice: &[u8]) -> io::Result<()> {
    while !slice.is_empty() {
        match sink.write(slice) {
            Ok(0) => {
                return Err(io::Error::new(
                    io::ErrorKind::WriteZero,
                    "failed to write whole buffer to local TTY",
                ));
            }
            Ok(n) => {
                let Some(rest) = slice.get(n..) else {
                    break;
                };
                slice = rest;
            }
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(err),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    #[cfg(unix)]
    #[tokio::test]
    async fn raw_input_reader_reads_bytes_and_unblocks_immediately_on_shutdown() {
        let mut fds = [0 as libc::c_int; 2];
        assert_eq!(unsafe { libc::pipe(fds.as_mut_ptr()) }, 0);
        let (rfd, wfd) = (fds[0], fds[1]);

        let mut reader = RawInputReader::start_unix_fd(rfd).expect("start reader");
        let payload = b"\x1b[1;5C\x02dhello";
        let written = unsafe { libc::write(wfd, payload.as_ptr().cast(), payload.len()) };
        assert!(written > 0);
        assert_eq!(written.cast_unsigned(), payload.len());

        let event = tokio::time::timeout(Duration::from_secs(2), reader.recv())
            .await
            .expect("reader timed out")
            .expect("reader closed early");
        match event {
            RawInputEvent::Bytes(bytes) => assert_eq!(bytes, payload),
            other => panic!("expected Bytes, got {other:?}"),
        }

        // Now with the pipe completely idle, shutdown must join promptly via wake pipe.
        let started = std::time::Instant::now();
        reader.shutdown();
        assert!(
            started.elapsed() < Duration::from_millis(250),
            "shutdown took too long: {:?}",
            started.elapsed()
        );

        unsafe {
            libc::close(rfd);
            libc::close(wfd);
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn raw_input_reader_reports_eof_when_writer_closes() {
        let mut fds = [0 as libc::c_int; 2];
        assert_eq!(unsafe { libc::pipe(fds.as_mut_ptr()) }, 0);
        let (rfd, wfd) = (fds[0], fds[1]);

        let mut reader = RawInputReader::start_unix_fd(rfd).expect("start reader");
        unsafe { libc::close(wfd) };

        let event = tokio::time::timeout(Duration::from_secs(2), reader.recv())
            .await
            .expect("reader timed out")
            .expect("reader closed");
        assert!(matches!(event, RawInputEvent::Eof));

        reader.shutdown();
        unsafe { libc::close(rfd) };
    }

    struct PartialSink {
        buf: Arc<Mutex<Vec<u8>>>,
        max_per_write: usize,
    }

    impl Write for PartialSink {
        fn write(&mut self, data: &[u8]) -> io::Result<usize> {
            let n = data.len().min(self.max_per_write);
            self.buf.lock().unwrap().extend_from_slice(&data[..n]);
            Ok(n)
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[tokio::test]
    async fn bounded_stdout_writer_handles_partial_writes_in_order() {
        let captured = Arc::new(Mutex::new(Vec::new()));
        let mut writer = BoundedStdoutWriter::start_with_sink(
            PartialSink {
                buf: Arc::clone(&captured),
                max_per_write: 3,
            },
            4,
            1024,
            Duration::from_secs(2),
        )
        .expect("start writer");

        writer.write(b"abcdefghij".to_vec()).await.unwrap();
        writer.write(b"0123456789".to_vec()).await.unwrap();
        writer.shutdown();

        assert_eq!(*captured.lock().unwrap(), b"abcdefghij0123456789");
    }

    struct SlowSink {
        delay: Duration,
    }

    impl Write for SlowSink {
        fn write(&mut self, data: &[u8]) -> io::Result<usize> {
            thread::sleep(self.delay);
            Ok(data.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[tokio::test]
    async fn bounded_stdout_writer_fails_explicitly_on_backpressure_timeout() {
        let mut writer = BoundedStdoutWriter::start_with_sink(
            SlowSink {
                delay: Duration::from_millis(250),
            },
            1,
            8,
            Duration::from_millis(60),
        )
        .expect("start writer");

        // First chunk enters the worker immediately; second fills the cap; third must fail explicitly.
        writer.write(b"12345678".to_vec()).await.unwrap();
        let err = writer
            .write(b"abcdefgh".to_vec())
            .await
            .expect_err("expected explicit backpressure timeout");
        assert!(
            err.to_string().contains("backpressure timeout"),
            "unexpected error: {err}"
        );
    }
}
