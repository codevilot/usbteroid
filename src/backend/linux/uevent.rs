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

    fn receive(&self, data: &mut [u8]) -> io::Result<Option<usize>> {
        // The address and buffer remain writable through the synchronous syscall.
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
            return Err(io::Error::last_os_error());
        }
        Ok((sender.nl_pid == 0).then_some(count as usize))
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
            match self.receive(&mut data) {
                Ok(Some(count))
                    if count >= data.len()
                        || data[..count]
                            .split(|b| *b == 0)
                            .any(|part| part == b"SUBSYSTEM=usb") =>
                {
                    return Ok(true);
                }
                Ok(_) => {}
                Err(error) if error.raw_os_error() == Some(libc::ENOBUFS) => return Ok(true),
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::Interrupted | io::ErrorKind::WouldBlock
                    ) => {}
                Err(error) => return Err(error),
            }
            if start.elapsed() >= timeout {
                return Ok(false);
            }
        }
    }
}

impl crate::topology::AttachmentEvents for Socket {
    fn drain(&self) -> Result<Vec<crate::topology::AttachmentEvent>, crate::backend::Error> {
        let mut events = Vec::new();
        let mut data = [0u8; 8192];
        for _ in 0..512 {
            let count = match self.receive(&mut data) {
                Ok(Some(count)) if count < data.len() => count,
                Ok(Some(_)) => {
                    return Err(io::Error::other("truncated USB attachment event").into());
                }
                Ok(None) => continue,
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => return Ok(events),
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(error.into()),
            };
            if let Some(event) = attachment(&data[..count]) {
                events.push(event);
            }
        }
        Err(io::Error::other("USB attachment event budget exhausted").into())
    }
}

fn attachment(data: &[u8]) -> Option<crate::topology::AttachmentEvent> {
    use crate::topology::{AttachmentAction, AttachmentEvent};
    let fields = || data.split(|byte| *byte == 0);
    if !fields().any(|part| part == b"SUBSYSTEM=usb")
        || !fields().any(|part| part == b"DEVTYPE=usb_device")
    {
        return None;
    }
    let action = match fields().find_map(|part| part.strip_prefix(b"ACTION="))? {
        b"add" => AttachmentAction::Add,
        b"remove" => AttachmentAction::Remove,
        _ => return None,
    };
    let devpath = fields().find_map(|part| part.strip_prefix(b"DEVPATH="))?;
    let path = std::str::from_utf8(devpath.rsplit(|byte| *byte == b'/').next()?).ok()?;
    if !path.as_bytes().first()?.is_ascii_digit()
        || !path
            .bytes()
            .all(|byte| byte.is_ascii_digit() || matches!(byte, b'-' | b'.'))
    {
        return None;
    }
    Some(AttachmentEvent {
        action,
        path: path.to_owned(),
    })
}
