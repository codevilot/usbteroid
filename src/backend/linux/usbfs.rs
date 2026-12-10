use crate::backend::Error;
use std::{fs::File, io, os::fd::AsRawFd};

#[repr(C)]
struct Control {
    request_type: u8,
    request: u8,
    value: u16,
    index: u16,
    length: u16,
    timeout_ms: u32,
    data: *mut libc::c_void,
}

pub(super) fn control(
    file: &File,
    request_type: u8,
    request: u8,
    value: u16,
    index: u16,
    data: &mut [u8],
) -> Result<usize, Error> {
    if !cfg!(any(target_arch = "x86_64", target_arch = "aarch64")) {
        return Err(Error::Unsupported("USBFS control transfer ABI"));
    }
    let mut transfer = Control {
        request_type,
        request,
        value,
        index,
        length: u16::try_from(data.len()).map_err(io::Error::other)?,
        timeout_ms: 1000,
        data: if data.is_empty() {
            std::ptr::null_mut()
        } else {
            data.as_mut_ptr().cast()
        },
    };
    // Linux USBDEVFS_CONTROL uses a 24-byte usbdevfs_ctrltransfer on these ABIs.
    // Both the transfer and its buffer live through the synchronous ioctl.
    let count = unsafe { libc::ioctl(file.as_raw_fd(), 0xc0185500u32 as _, &mut transfer) };
    if count < 0 {
        return Err(io::Error::last_os_error().into());
    }
    Ok(count as usize)
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct HubDescriptor {
    pub ports: u8,
    pub individual_power: bool,
}

impl HubDescriptor {
    fn decode(bytes: &[u8], kind: u8) -> Option<Self> {
        let &[length, descriptor_type, ports, low, high, ..] = bytes else {
            return None;
        };
        if length < 7 || usize::from(length) > bytes.len() || descriptor_type != kind {
            return None;
        }
        Some(Self {
            ports,
            individual_power: u16::from_le_bytes([low, high]) & 3 == 1,
        })
    }
}

pub(super) fn hub_descriptor(file: &File, kind: u8) -> Result<Option<HubDescriptor>, Error> {
    let mut bytes = [0; 64];
    let count = control(file, 0xa0, 6, u16::from(kind) << 8, 0, &mut bytes)?;
    Ok(bytes
        .get(..count)
        .and_then(|bytes| HubDescriptor::decode(bytes, kind)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_usb2_and_superspeed_power_modes_and_port_counts() {
        for kind in [0x29, 0x2a] {
            assert_eq!(
                HubDescriptor::decode(&[7, kind, 4, 1, 0, 0, 0], kind),
                Some(HubDescriptor {
                    ports: 4,
                    individual_power: true
                })
            );
            assert_eq!(
                HubDescriptor::decode(&[7, kind, 4, 0, 0, 0, 0], kind),
                Some(HubDescriptor {
                    ports: 4,
                    individual_power: false
                })
            );
        }
        assert_eq!(HubDescriptor::decode(&[7, 0x2a, 4, 1, 0, 0, 0], 0x29), None);
        assert_eq!(HubDescriptor::decode(&[7, 0x29, 4, 1, 0], 0x29), None);
    }
}
