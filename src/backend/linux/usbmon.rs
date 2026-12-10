use crate::{backend::Support, telemetry::Usbmon};
use std::{
    fs::{File, OpenOptions},
    io::{self, BufRead, BufReader},
    os::{fd::AsRawFd, unix::fs::OpenOptionsExt},
    time::{Duration, Instant},
};

const STREAM: &str = "/sys/kernel/debug/usb/usbmon/0u";
const MAX_RECORDS: usize = 100_000;

fn open() -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW)
        .open(STREAM)
}

pub(super) fn support() -> Support {
    // The NUL-terminated path is static. Check with effective credentials
    // without opening the capture stream.
    let accessible = unsafe {
        libc::faccessat(
            libc::AT_FDCWD,
            c"/sys/kernel/debug/usb/usbmon/0u".as_ptr(),
            libc::R_OK,
            libc::AT_EACCESS,
        )
    };
    if accessible == 0 {
        return Support::Supported;
    }
    match io::Error::last_os_error().kind() {
        io::ErrorKind::PermissionDenied => Support::PermissionRequired,
        io::ErrorKind::NotFound => Support::Unsupported,
        _ => Support::Unknown,
    }
}

pub fn capture(duration: Duration) -> io::Result<(Usbmon, Duration, bool)> {
    capture_samples(duration, Usbmon::record)
}

pub(super) fn capture_recovery(duration: Duration) -> io::Result<(Usbmon, Duration, bool)> {
    capture_samples(duration, Usbmon::record_recovery)
}

fn capture_samples(
    duration: Duration,
    record_line: fn(&mut Usbmon, &str),
) -> io::Result<(Usbmon, Duration, bool)> {
    let mut input = BufReader::new(open()?);
    let mut parser = Usbmon::default();
    let mut record = Vec::with_capacity(256);
    let start = Instant::now();
    let mut count = 0;
    while count < MAX_RECORDS && start.elapsed() < duration {
        match input.read_until(b'\n', &mut record) {
            Ok(0) => break,
            Ok(_) => {
                if let Ok(line) = std::str::from_utf8(&record) {
                    record_line(&mut parser, line);
                }
                record.clear();
                count += 1;
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                let mut fd = libc::pollfd {
                    fd: input.get_ref().as_raw_fd(),
                    events: libc::POLLIN,
                    revents: 0,
                };
                let millis = duration
                    .saturating_sub(start.elapsed())
                    .as_millis()
                    .min(i32::MAX as u128) as i32;
                if millis == 0 {
                    break;
                }
                // poll uses one initialized descriptor, owned by input for this call.
                if unsafe { libc::poll(&mut fd, 1, millis) } < 0 {
                    let error = io::Error::last_os_error();
                    if error.kind() != io::ErrorKind::Interrupted {
                        return Err(error);
                    }
                }
            }
            Err(error) => return Err(error),
        }
    }
    Ok((parser, start.elapsed(), count == MAX_RECORDS))
}
