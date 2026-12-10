use super::{Hooks, Report, ResultStatus, Stage};
use crate::{
    backend::Backend,
    model::{Device, changed_attachments, same_attachment, same_physical_device},
    topology::{Attachment, downstream},
};
use std::{collections::BTreeSet, time::Duration};

pub(super) struct Verification<'a> {
    pub(super) target: &'a Device,
    pub(super) before: &'a [Device],
    pub(super) hubs: &'a BTreeSet<String>,
}

impl Verification<'_> {
    pub(super) fn run(
        &self,
        backend: &mut dyn Backend,
        hooks: &mut dyn Hooks,
        report: &mut Report,
    ) -> Vec<Device> {
        let mut affected: BTreeSet<_> = report
            .power
            .iter()
            .flat_map(|evidence| evidence.affected_ports.iter().cloned())
            .collect();
        let mut last = Vec::new();
        let mut absent = false;
        for _ in 0..8 {
            backend.verification_pause(Duration::from_millis(250));
            let Ok(snapshot) = backend.snapshot() else {
                report
                    .failure
                    .get_or_insert("post-recovery inventory unavailable");
                break;
            };
            affected.extend(changed_attachments(self.before, &snapshot, |d| {
                self.neighbor(d)
            }));
            let device = snapshot
                .iter()
                .find(|d| same_physical_device(self.target, d, &snapshot));
            absent |= device.is_none() && !snapshot.iter().any(|d| d.path == self.target.path);
            if let Some(device) = device {
                report.reenumerated |= absent
                    || device.path != self.target.path
                    || device.bus != self.target.bus
                    || device.address != self.target.address;
            }
            report.stable_samples = match (report.after.as_ref(), device) {
                (Some(old), Some(new)) if same_attachment(old, new) => report.stable_samples + 1,
                (_, Some(_)) => 1,
                _ => 0,
            };
            report.after = device.cloned();
            last = snapshot;
            if report.stable_samples >= 3 || !affected.is_empty() {
                break;
            }
        }
        if let Some(device) = &report.after
            && report.failure.is_none()
        {
            report.communication_errors = backend
                .communication_errors(device, Duration::from_millis(500))
                .ok()
                .flatten();
            report.data_flow = hooks.run(Stage::HealthCheck);
            if let Some(success) = report.data_flow {
                report.hooks.push((Stage::HealthCheck, success));
            }
            match backend.snapshot() {
                Ok(final_snapshot) => {
                    affected.extend(changed_attachments(self.before, &final_snapshot, |d| {
                        self.neighbor(d)
                    }));
                    let final_device = final_snapshot
                        .iter()
                        .find(|d| same_physical_device(self.target, d, &final_snapshot));
                    if !final_device.is_some_and(|d| same_attachment(device, d)) {
                        report.stable_samples = 0;
                        report.data_flow = None;
                        report.communication_errors = None;
                    }
                    report.after = final_device.cloned();
                    last = final_snapshot;
                }
                Err(_) => {
                    report.stable_samples = 0;
                    report.failure = Some("final attachment could not be checked");
                }
            }
        }
        report.after_attachments = last
            .iter()
            .filter(|d| {
                self.hubs.contains(&d.path) || self.hubs.iter().any(|hub| downstream(hub, &d.path))
            })
            .map(Attachment::from)
            .collect();
        report.after_ports = backend
            .ports(&last)
            .unwrap_or_default()
            .into_iter()
            .filter(|port| self.hubs.contains(&port.hub))
            .collect();
        for before in &report.before_ports {
            if before.path != self.target.path
                && self.target.companion.as_ref() != Some(&before.path)
                && report.after_ports.iter().any(|after| {
                    before.path == after.path
                        && before.status.zip(after.status).is_some_and(|(a, b)| {
                            (a.powered, a.connected, a.enabled)
                                != (b.powered, b.connected, b.enabled)
                        })
                })
            {
                affected.insert(before.path.clone());
            }
        }
        report.affected_ports = affected.into_iter().collect();
        last
    }

    fn neighbor(&self, device: &Device) -> bool {
        device.path != self.target.path
            && self.target.companion.as_ref() != Some(&device.path)
            && self.hubs.iter().any(|hub| downstream(hub, &device.path))
    }
}

pub(super) fn classify(report: &Report, last: &[Device], target: &Device) -> ResultStatus {
    use ResultStatus::*;
    if report.failure.is_some() || report.data_flow == Some(false) {
        return Failed;
    }
    let Some(device) = &report.after else {
        return if last.is_empty()
            || last
                .iter()
                .any(|d| d.path == target.path || target.companion.as_ref() == Some(&d.path))
        {
            Unverified
        } else {
            Failed
        };
    };
    if report.communication_errors.is_some_and(|n| n > 0)
        || device
            .speed
            .zip(report.expected)
            .is_some_and(|(a, b)| a < b)
    {
        return Degraded;
    }
    if report.stable_samples >= 3
        && device.speed.zip(report.expected).is_some()
        && report.data_flow == Some(true)
        && report.communication_errors == Some(0)
        && report.affected_ports.is_empty()
        && (!report.strategy.uses_power() || report.reenumerated)
        && report
            .warm_reset
            .as_ref()
            .is_none_or(|warm| warm.completion_observed && warm.link_operational)
    {
        Recovered
    } else {
        Unverified
    }
}
