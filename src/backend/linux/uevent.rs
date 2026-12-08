use std::{
    io, mem,
    os::fd::{AsRawFd, FromRawFd, OwnedFd},
    time::{Duration, Instant},
};

pub(super) struct Socket(OwnedFd);

impl Socket {
    pub(super) fn open() -> io::Result<Self> {
        // socket returns a fresh descriptor on success.
        let fd = unsafe {
            libc::socket(
                libc::AF_NETLINK,
                libc::SOCK_DGRAM | libc::SOCK_CLOEXEC | libc::SOCK_NONBLOCK,
                libc::NETLINK_KOBJECT_UEVENT,
            )
        };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        // The descriptor was just allocated and ownership has not been transferred.
        let fd = unsafe { OwnedFd::from_raw_fd(fd) };
        // sockaddr_nl has reserved padding which must be zero.
        let mut address: libc::sockaddr_nl = unsafe { mem::zeroed() };
        address.nl_family = libc::AF_NETLINK as _;
        address.nl_groups = 1;
        // address is initialized and lives through the syscall.
        if unsafe {
            libc::bind(
                fd.as_raw_fd(),
                (&raw const address).cast(),
                mem::size_of_val(&address) as _,
            )
        } < 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(fd))
    }

    pub(super) fn wait(&self, timeout: Duration) -> io::Result<bool> {
        let start = Instant::now();
        let mut data = [0u8; 8192];
        loop {
            let remaining = timeout.saturating_sub(start.elapsed());
            let millis = remaining
                .as_millis()
                .clamp(u128::from(!remaining.is_zero()), i32::MAX as u128)
                as i32;
            let mut poll = libc::pollfd {
                fd: self.0.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            // poll points to one initialized pollfd.
            match unsafe { libc::poll(&mut poll, 1, millis) } {
                0 => return Ok(false),
                -1 if io::Error::last_os_error().kind() == io::ErrorKind::Interrupted => continue,
                -1 => return Err(io::Error::last_os_error()),
                _ => {}
            }
            // The address storage and receive buffer are initialized and writable.
            let mut sender: libc::sockaddr_nl = unsafe { mem::zeroed() };
            let mut size = mem::size_of_val(&sender) as libc::socklen_t;
            let count = unsafe {
                libc::recvfrom(
                    self.0.as_raw_fd(),
                    data.as_mut_ptr().cast(),
                    data.len(),
                    libc::MSG_TRUNC,
                    (&raw mut sender).cast(),
                    &mut size,
                )
            };
            if count < 0 {
                let error = io::Error::last_os_error();
                if error.raw_os_error() == Some(libc::ENOBUFS) {
                    return Ok(true);
                }
                if !matches!(
                    error.kind(),
                    io::ErrorKind::Interrupted | io::ErrorKind::WouldBlock
                ) {
                    return Err(error);
                }
            } else if sender.nl_pid == 0
                && (count as usize >= data.len()
                    || data[..count as usize]
                        .split(|b| *b == 0)
                        .any(|part| part == b"SUBSYSTEM=usb"))
            {
                return Ok(true);
            }
            if start.elapsed() >= timeout {
                return Ok(false);
            }
        }
    }
}
