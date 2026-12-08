use crate::{model::Device, recovery::Action};
use serde::Serialize;
use std::{io, time::Duration};

#[cfg(all(target_os = "linux", feature = "linux-native"))]
pub mod linux;
pub mod mock;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error("{0} is unsupported")]
    Unsupported(&'static str),
    #[error("target changed during recovery")]
    TargetChanged,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum Support {
    Supported,
    Unsupported,
    Unknown,
    PermissionRequired,
}

#[derive(Debug, Serialize)]
pub struct Capabilities {
    pub discovery: Support,
    pub events: Support,
    pub device_reset: Support,
    pub port_reset: Support,
    pub power_cycle: Support,
    pub urb_counter: Support,
    pub usbmon: Support,
    pub kernel_log: Support,
    pub ftrace: Support,
    pub xhci_trace: Support,
}

pub trait Backend {
    fn snapshot(&self) -> Result<Vec<Device>, Error>;
    fn capabilities(&self, device: Option<&Device>) -> Capabilities;

    fn wait(&mut self, _timeout: Duration) -> Result<bool, Error> {
        Err(Error::Unsupported("device events"))
    }

    fn recover(&mut self, _device: &Device, _action: Action) -> Result<(), Error> {
        Err(Error::Unsupported("USB recovery"))
    }
}

pub trait Clock {
    fn now(&self) -> Duration;
    fn sleep(&mut self, duration: Duration);
}
