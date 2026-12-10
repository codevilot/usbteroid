use crate::{
    backend::{Backend, Error, Support},
    diagnostics::{Assessment, ancestors},
    model::{Confidence, Device, Speed, Status, same_physical_device},
};
use serde::Serialize;
use std::{collections::BTreeMap, sync::Mutex, time::Duration};

pub(crate) static RECOVERY_LOCK: Mutex<()> = Mutex::new(());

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
    } else if communication_fault
        && assessment.status != Status::Degraded
        && caps.device_reset == Support::Supported
    {
        Action::DeviceReset
    } else if communication_fault
        && assessment.status != Status::Degraded
        && caps.driver_rebind == Support::Supported
    {
        Action::DriverRebind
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
    PartiallyRecovered,
    Failed,
    Unsupported,
    Unsafe,
}

pub trait HealthCheck {
    fn healthy(&self, device: &Device) -> bool;
}

#[derive(Debug, Default, Serialize)]
pub struct Evidence {
    pub command_succeeded: Option<bool>,
    pub reenumerated: bool,
    pub companion_reconnected: bool,
    pub final_speed: Option<Speed>,
    pub stable_samples: usize,
    pub urb_activity: bool,
    pub fault_recurred: Option<bool>,
    pub vbus_confirmed: Option<bool>,
}

#[derive(Default)]
pub struct Recovery {
    attempts: BTreeMap<String, (u32, Duration)>,
    shared_cooldown: BTreeMap<String, Duration>,
    minimum_cooldown: Duration,
    pub evidence: Evidence,
}

impl Recovery {
    pub fn automatic() -> Self {
        Self {
            minimum_cooldown: Duration::from_secs(30),
            ..Self::default()
        }
    }

    pub fn execute(
        &mut self,
        backend: &mut dyn Backend,
        request: Request<'_>,
    ) -> Result<Outcome, Error> {
        self.evidence = Evidence::default();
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
            Action::DeviceReset | Action::DriverRebind | Action::PortReset | Action::PowerCycle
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
        *next = now.saturating_add(Duration::from_secs(2 << *tries).max(self.minimum_cooldown));
        let command = backend.recover(current, plan.action);
        self.evidence.command_succeeded = Some(command.is_ok());
        command?;
        let outcome = verify(
            backend,
            current,
            expected.or(current.speed),
            plan.action,
            health,
            &mut self.evidence,
        )?;
        if self.minimum_cooldown.is_zero()
            && matches!(outcome, Outcome::UsbVerified | Outcome::ApplicationVerified)
        {
            *tries = 0;
        }
        Ok(outcome)
    }
}

fn verify(
    backend: &mut dyn Backend,
    current: &Device,
    expected: Option<Speed>,
    action: Action,
    health: Option<&dyn HealthCheck>,
    evidence: &mut Evidence,
) -> Result<Outcome, Error> {
    let mut previous: Option<Device> = None;
    let mut activity = false;
    let mut stable_samples = 0;
    let mut absent = false;
    let link_upgrade = current
        .speed
        .zip(expected)
        .is_some_and(|(a, b)| a < b && b >= Speed::Super);
    if action == Action::PowerCycle {
        evidence.vbus_confirmed = Some(backend.power_loss_confirmed());
    }
    for _ in 0..12 {
        backend.verification_pause(Duration::from_millis(250));
        let after = backend.snapshot()?;
        let observed = after
            .iter()
            .find(|d| same_physical_device(current, d, &after));
        absent |= observed.is_none() && !after.iter().any(|d| d.path == current.path);
        if let Some(d) = observed {
            evidence.reenumerated |= absent
                || d.bus != current.bus
                || d.address != current.address
                || d.path != current.path;
            evidence.companion_reconnected |= current.companion.as_deref() == Some(&d.path);
        }
        evidence.final_speed = observed.and_then(|d| d.speed);
        let eligible = observed.filter(|d| {
            d.speed.is_some()
                && expected.is_none_or(|speed| d.speed.is_some_and(|actual| actual >= speed))
                && current
                    .drivers
                    .iter()
                    .all(|driver| d.drivers.contains(driver))
                && ancestors(d, &after)
                    .last()
                    .is_some_and(|hub| hub.path == d.root)
        });
        if let Some(d) = eligible {
            let stable = previous.as_ref().is_some_and(|p| {
                p.path == d.path
                    && p.address == d.address
                    && p.bus == d.bus
                    && p.speed == d.speed
                    && p.drivers == d.drivers
            });
            let baseline = if stable {
                previous.as_ref()
            } else {
                Some(current)
            };
            let increased = baseline
                .filter(|p| p.path == d.path && p.bus == d.bus && p.address == d.address)
                .and_then(|p| p.urb_count.zip(d.urb_count))
                .is_some_and(|(a, b)| b > a);
            activity = if stable {
                activity || increased
            } else {
                increased
            };
            stable_samples = if stable { stable_samples + 1 } else { 1 };
            evidence.urb_activity = activity;
            evidence.stable_samples = stable_samples;
            if stable_samples >= 3
                && activity
                && (!link_upgrade
                    || (evidence.reenumerated
                        && (current.companion.is_none() || evidence.companion_reconnected)))
            {
                evidence.fault_recurred = backend
                    .communication_fault(d, Duration::from_millis(500))
                    .ok();
                if evidence.fault_recurred == Some(true) {
                    return Ok(Outcome::PartiallyRecovered);
                }
                if action == Action::PowerCycle && !backend.power_loss_confirmed() {
                    return Ok(Outcome::Unverified);
                }
                return Ok(match health {
                    Some(check) if check.healthy(d) => Outcome::ApplicationVerified,
                    Some(_) => Outcome::ApplicationFailed,
                    None => Outcome::UsbVerified,
                });
            }
        } else {
            activity = false;
            stable_samples = 0;
            evidence.stable_samples = 0;
            evidence.urb_activity = false;
        }
        previous = eligible.cloned();
    }
    Ok(if stable_samples >= 3 {
        Outcome::PartiallyRecovered
    } else {
        Outcome::Unverified
    })
}

pub struct Request<'a> {
    pub device: &'a Device,
    pub plan: &'a Plan,
    pub expected: Option<Speed>,
    pub now: Duration,
    pub dry_run: bool,
    pub health: Option<&'a dyn HealthCheck>,
}
