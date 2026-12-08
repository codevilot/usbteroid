use crate::{
    backend::{Backend, Error, Support},
    diagnostics::{Assessment, ancestors},
    model::{Confidence, Device, Speed, Status, same_physical_device},
};
use serde::Serialize;
use std::{collections::BTreeMap, sync::Mutex, time::Duration};

static RECOVERY_LOCK: Mutex<()> = Mutex::new(());

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum Action {
    Observe,
    DeviceReset,
    DriverRebind,
    PortReset,
    PowerCycle,
    HubReset,
    ControllerReset,
}

#[derive(Debug, Serialize)]
pub struct Plan {
    pub action: Action,
    pub impact: Vec<String>,
    pub reason: &'static str,
}

pub fn plan(
    backend: &dyn Backend,
    device: &Device,
    snapshot: &[Device],
    assessment: &Assessment,
    opted_in: bool,
    communication_fault: bool,
) -> Plan {
    let observe = |reason| Plan {
        action: Action::Observe,
        impact: Vec::new(),
        reason,
    };
    if device.protected || device.class == 9 || !opted_in {
        return observe("protected device or no explicit recovery opt-in");
    }
    if !same_physical_device(device, device, snapshot) {
        return observe("ambiguous device identity");
    }
    let caps = backend.capabilities(Some(device));
    let action = if assessment.status == Status::Degraded
        && matches!(
            assessment.confidence,
            Confidence::High | Confidence::Confirmed
        ) {
        if caps.port_reset == Support::Supported {
            Action::PortReset
        } else if caps.power_cycle == Support::Supported {
            Action::PowerCycle
        } else {
            return observe("no verified link recovery available");
        }
    } else if communication_fault && caps.device_reset == Support::Supported {
        Action::DeviceReset
    } else {
        return observe("insufficient evidence or capability for recovery");
    };
    if companion_occupied(device, snapshot, action) {
        return observe("companion port is occupied");
    }
    Plan {
        action,
        impact: vec![device.path.clone()],
        reason: "supported scoped recovery for an opted-in device",
    }
}

fn companion_occupied(device: &Device, snapshot: &[Device], action: Action) -> bool {
    matches!(action, Action::PortReset | Action::PowerCycle)
        && device
            .companion
            .as_ref()
            .is_some_and(|peer| snapshot.iter().any(|d| &d.path == peer))
}

pub fn hub_impact(hub: &Device, snapshot: &[Device]) -> Vec<String> {
    snapshot
        .iter()
        .filter(|d| d.path == hub.path || ancestors(d, snapshot).iter().any(|a| a.path == hub.path))
        .map(|d| d.path.clone())
        .collect()
}

pub fn hub_has_protected_devices(hub: &Device, snapshot: &[Device]) -> bool {
    snapshot.iter().any(|d| {
        d.protected
            && d.path != hub.path
            && ancestors(d, snapshot).iter().any(|a| a.path == hub.path)
    })
}

#[derive(Debug, Serialize, PartialEq, Eq)]
pub enum Outcome {
    Observing,
    DryRun,
    CoolingDown,
    CircuitOpen,
    Busy,
    UsbVerified,
    ApplicationVerified,
    ApplicationFailed,
    Unverified,
}

pub trait HealthCheck {
    fn healthy(&self, device: &Device) -> bool;
}

#[derive(Default)]
pub struct Recovery {
    attempts: BTreeMap<String, (u32, Duration)>,
    shared_cooldown: BTreeMap<String, Duration>,
}

impl Recovery {
    pub fn execute(
        &mut self,
        backend: &mut dyn Backend,
        request: Request<'_>,
    ) -> Result<Outcome, Error> {
        let Request {
            device,
            plan,
            expected,
            now,
            dry_run,
            health,
        } = request;
        if plan.action == Action::Observe {
            return Ok(Outcome::Observing);
        }
        if dry_run {
            return Ok(Outcome::DryRun);
        }
        let Ok(_guard) = RECOVERY_LOCK.try_lock() else {
            return Ok(Outcome::Busy);
        };
        if self.attempts.len() >= 1024 && !self.attempts.contains_key(&device.path) {
            return Ok(Outcome::CircuitOpen);
        }
        let (tries, next) = self.attempts.entry(device.path.clone()).or_default();
        if *tries >= 3 {
            return Ok(Outcome::CircuitOpen);
        }
        if now < *next {
            return Ok(Outcome::CoolingDown);
        }
        let before = backend.snapshot()?;
        let current = before
            .iter()
            .find(|d| {
                d.path == device.path
                    && same_physical_device(device, d, &before)
                    && d.bus == device.bus
                    && d.address == device.address
                    && !d.protected
                    && d.class != 9
            })
            .ok_or(Error::TargetChanged)?;
        if !matches!(
            plan.action,
            Action::DeviceReset | Action::PortReset | Action::PowerCycle
        ) || plan.impact != [current.path.clone()]
        {
            return Err(Error::Unsupported("unverified recovery scope"));
        }
        if companion_occupied(current, &before, plan.action) {
            return Err(Error::TargetChanged);
        }
        if matches!(plan.action, Action::PortReset | Action::PowerCycle)
            && let Some(parent) = &current.parent
        {
            self.shared_cooldown.retain(|_, deadline| now < *deadline);
            if self.shared_cooldown.contains_key(parent) {
                return Ok(Outcome::CoolingDown);
            }
            if self.shared_cooldown.len() >= 1024 {
                return Ok(Outcome::CircuitOpen);
            }
            self.shared_cooldown
                .insert(parent.clone(), now.saturating_add(Duration::from_secs(4)));
        }
        *tries += 1;
        *next = now.saturating_add(Duration::from_secs(2 << *tries));
        backend.recover(current, plan.action)?;
        let after = backend.snapshot()?;
        let Some(observed) = after
            .iter()
            .find(|d| same_physical_device(current, d, &after))
        else {
            return Ok(Outcome::Unverified);
        };
        if expected.is_some_and(|speed| observed.speed.is_none_or(|actual| actual < speed))
            || observed.speed.is_none()
            || current
                .drivers
                .iter()
                .any(|driver| !observed.drivers.contains(driver))
            || ancestors(observed, &after)
                .last()
                .is_none_or(|hub| hub.path != observed.root)
            || !matches!(current.urb_count.zip(observed.urb_count), Some((before, after)) if after > before)
        {
            return Ok(Outcome::Unverified);
        }
        let outcome = match health {
            Some(check) if check.healthy(observed) => Outcome::ApplicationVerified,
            Some(_) => Outcome::ApplicationFailed,
            None => Outcome::UsbVerified,
        };
        if outcome != Outcome::ApplicationFailed {
            *tries = 0;
        }
        Ok(outcome)
    }
}

pub struct Request<'a> {
    pub device: &'a Device,
    pub plan: &'a Plan,
    pub expected: Option<Speed>,
    pub now: Duration,
    pub dry_run: bool,
    pub health: Option<&'a dyn HealthCheck>,
}
