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
    Unsafe,
    RequiresUserApproval,
    Unverified,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RecoveryMethod {
    DeviceReset,
    DriverRebind,
    PortReset,
    PortPowerCycle,
    HubRecovery,
}

#[derive(Debug, Serialize)]
pub struct Capabilities {
    pub discovery: Support,
    pub events: Support,
    pub device_reset: Support,
    pub driver_rebind: Support,
    pub hub_recovery: Support,
    pub port_reset: Support,
    pub power_cycle: Support,
    pub urb_counter: Support,
    pub usbmon: Support,
    pub kernel_log: Support,
    pub ftrace: Support,
    pub xhci_trace: Support,
}

impl Capabilities {
    pub fn recovery(&self, method: RecoveryMethod) -> Support {
        match method {
            RecoveryMethod::DeviceReset => self.device_reset,
            RecoveryMethod::DriverRebind => self.driver_rebind,
            RecoveryMethod::PortReset => self.port_reset,
            RecoveryMethod::PortPowerCycle => self.power_cycle,
            RecoveryMethod::HubRecovery => self.hub_recovery,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct TraceFormat {
    pub event: &'static str,
    pub fields: Vec<String>,
}

pub trait Backend {
    fn snapshot(&self) -> Result<Vec<Device>, Error>;
    fn capabilities(&self, device: Option<&Device>) -> Capabilities;

    fn sample_payload(&self, _device: &Device) -> Result<Option<u64>, Error> {
        Ok(None)
    }

    fn controller_kind(&self, _device: &Device) -> Option<&'static str> {
        None
    }

    fn trace_formats(&self) -> Vec<TraceFormat> {
        Vec::new()
    }

    fn wait(&mut self, _timeout: Duration) -> Result<bool, Error> {
        Err(Error::Unsupported("device events"))
    }

    /// Observe a bounded sample of target-specific communication failures.
    fn communication_fault(&self, _device: &Device, _duration: Duration) -> Result<bool, Error> {
        Ok(false)
    }

    fn verification_pause(&mut self, duration: Duration) {
        std::thread::sleep(duration);
    }

    fn power_loss_confirmed(&self) -> bool {
        false
    }

    fn recover(&mut self, _device: &Device, _action: Action) -> Result<(), Error> {
        Err(Error::Unsupported("USB recovery"))
    }
}

pub trait Clock {
    fn now(&self) -> Duration;
    fn sleep(&mut self, duration: Duration);
}
