use crate::{
    backend::Backend,
    diagnostics::Assessment,
    model::{Device, Speed, Status, same_physical_device},
    recovery::{self, Action, Plan},
};
use std::time::Duration;

#[derive(Default)]
pub struct Automatic {
    attachment: Option<Device>,
    stable_since: Duration,
    fault_since: Option<Duration>,
}

impl Automatic {
    pub fn evaluate(
        &mut self,
        backend: &dyn Backend,
        device: &Device,
        snapshot: &[Device],
        signals: Signals<'_>,
    ) -> Option<Plan> {
        let Signals {
            assessment,
            history,
            communication_fault,
            now,
        } = signals;
        if device.protected
            || device.urb_count.is_none()
            || device.drivers.is_empty()
            || !same_physical_device(device, device, snapshot)
        {
            *self = Self::default();
            return None;
        }
        if !self.attachment.as_ref().is_some_and(|old| {
            old.address == device.address
                && old.bus == device.bus
                && old.path == device.path
                && old.speed == device.speed
                && same_physical_device(old, device, snapshot)
        }) {
            self.attachment = Some(device.clone());
            self.stable_since = now;
            self.fault_since = None;
        }
        let fallback = assessment.status == Status::Degraded
            && assessment.expected.is_some_and(|expected| {
                expected >= Speed::Super && history.is_some_and(|speed| speed >= expected)
            });
        if !(fallback || communication_fault) {
            self.fault_since = None;
            return None;
        }
        let since = *self.fault_since.get_or_insert(now);
        if now.saturating_sub(self.stable_since) < Duration::from_secs(3)
            || now.saturating_sub(since) < Duration::from_secs(5)
        {
            return None;
        }
        let plan = recovery::plan(
            backend,
            device,
            snapshot,
            assessment,
            true,
            communication_fault,
        );
        if matches!(
            plan.action,
            Action::PowerCycle | Action::HubReset | Action::ControllerReset
        ) {
            return Some(Plan {
                action: Action::Observe,
                impact: vec![],
                reason: "power and shared recovery require a separate explicit policy",
            });
        }
        Some(plan)
    }
}

pub struct Signals<'a> {
    pub assessment: &'a Assessment,
    pub history: Option<Speed>,
    pub communication_fault: bool,
    pub now: Duration,
}
