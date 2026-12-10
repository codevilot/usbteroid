use crate::{
    backend::{Backend, Error},
    diagnostics::Assessment,
    model::{Device, Speed, Status, same_attachment, same_physical_device},
    recovery::{Action, RECOVERY_LOCK},
    topology::{
        Attachment, AttachmentAction, AttachmentEvent, Mapping, Port, PowerEvidence, PowerTiming,
        WarmReset, downstream,
    },
};
mod verification;
use serde::Serialize;
use std::collections::BTreeSet;
use verification::{Verification, classify};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Strategy {
    Observe,
    DeviceReset,
    InterfaceRebind,
    WarmReset,
    CompanionPowerCycle,
    SinglePortPowerCycle,
}

pub fn choose(
    backend: &dyn Backend,
    device: &Device,
    assessment: &Assessment,
    repeated_fault: bool,
    unsuccessful_reset: bool,
) -> Strategy {
    use crate::backend::Support::Supported;
    if !repeated_fault || device.protected {
        return Strategy::Observe;
    }
    let caps = backend.capabilities(Some(device));
    if !unsuccessful_reset && caps.device_reset == Supported {
        Strategy::DeviceReset
    } else if caps.driver_rebind == Supported {
        Strategy::InterfaceRebind
    } else if assessment.status == Status::Degraded
        && device.speed.is_some_and(|speed| speed >= Speed::Super)
        && backend.warm_reset_supported(device)
    {
        Strategy::WarmReset
    } else {
        Strategy::Observe
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ResultStatus {
    Recovered,
    Degraded,
    Failed,
    Unverified,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Stage {
    PreRecovery,
    PostRecovery,
    HealthCheck,
    OnSuccess,
    OnDegraded,
    OnFailure,
}

pub trait Hooks {
    /// None means no hook configured. Pre/post hooks may manage an application lease.
    fn run(&mut self, stage: Stage) -> Option<bool>;
}

#[derive(Debug, Serialize)]
pub struct Report {
    pub result: ResultStatus,
    pub strategy: Strategy,
    pub command_succeeded: Option<bool>,
    pub expected: Option<Speed>,
    pub before: Device,
    pub after: Option<Device>,
    pub before_attachments: Vec<Attachment>,
    pub after_attachments: Vec<Attachment>,
    pub before_ports: Vec<Port>,
    pub after_ports: Vec<Port>,
    pub reenumerated: bool,
    pub stable_samples: usize,
    pub communication_errors: Option<u64>,
    pub data_flow: Option<bool>,
    pub warm_reset: Option<WarmReset>,
    pub power: Option<PowerEvidence>,
    pub vbus_confirmed: Option<bool>,
    pub affected_ports: Vec<String>,
    pub attachment_events: Option<Vec<AttachmentEvent>>,
    pub hooks: Vec<(Stage, bool)>,
    pub unverified: Vec<&'static str>,
    pub failure: Option<&'static str>,
}

impl Strategy {
    fn uses_power(self) -> bool {
        matches!(self, Self::CompanionPowerCycle | Self::SinglePortPowerCycle)
    }
}

impl Report {
    fn hook(&mut self, hooks: &mut dyn Hooks, stage: Stage) -> bool {
        if let Some(success) = hooks.run(stage) {
            self.hooks.push((stage, success));
            success
        } else {
            true
        }
    }
}

pub struct Request<'a> {
    pub target: &'a Device,
    pub strategy: Strategy,
    pub expected: Option<Speed>,
    pub timing: PowerTiming,
    pub protected_paths: &'a [String],
}

pub fn execute(
    backend: &mut dyn Backend,
    request: Request<'_>,
    hooks: &mut dyn Hooks,
) -> Result<Report, Error> {
    let _lock = RECOVERY_LOCK
        .try_lock()
        .map_err(|_| Error::Unsupported("recovery is busy"))?;
    let before = backend.snapshot()?;
    let current = before
        .iter()
        .find(|d| {
            d.path == request.target.path
                && d.bus == request.target.bus
                && d.address == request.target.address
                && !d.protected
                && d.class != 9
                && same_physical_device(request.target, d, &before)
        })
        .ok_or(Error::TargetChanged)?;
    let before_ports = backend.ports(&before)?;
    let peer = before_ports
        .iter()
        .find(|p| p.path == current.path && p.mapping == Mapping::Verified)
        .and_then(|port| port.companion.clone());
    let mut hubs = BTreeSet::new();
    hubs.extend(current.parent.iter().cloned());
    if request.strategy == Strategy::CompanionPowerCycle {
        let peer_port = peer
            .as_deref()
            .and_then(|peer| before_ports.iter().find(|p| p.path == peer))
            .filter(|p| {
                p.mapping == Mapping::Verified && p.companion.as_deref() == Some(&current.path)
            })
            .ok_or(Error::Unsupported(
                "verified reciprocal companion mapping required",
            ))?;
        if before.iter().any(|d| d.path == peer_port.path) {
            return Err(Error::Unsupported("companion port occupied"));
        }
        hubs.insert(peer_port.hub.clone());
    }
    let protected = |d: &Device| {
        request.protected_paths.contains(&d.path) || (request.strategy.uses_power() && d.protected)
    };
    if request.protected_paths.contains(&current.path)
        || before.iter().any(|d| {
            d.path != current.path
                && d.parent.as_ref().is_some_and(|p| hubs.contains(p))
                && protected(d)
        })
    {
        return Err(Error::Unsupported("protected device in recovery scope"));
    }

    let mut report = Report {
        result: ResultStatus::Unverified,
        strategy: request.strategy,
        command_succeeded: None,
        expected: request.expected,
        before: current.clone(),
        after: None,
        before_attachments: before
            .iter()
            .filter(|d| hubs.contains(&d.path) || hubs.iter().any(|hub| downstream(hub, &d.path)))
            .map(Attachment::from)
            .collect(),
        after_attachments: Vec::new(),
        before_ports: Vec::new(),
        after_ports: Vec::new(),
        reenumerated: false,
        stable_samples: 0,
        communication_errors: None,
        data_flow: None,
        warm_reset: None,
        power: None,
        vbus_confirmed: None,
        affected_ports: Vec::new(),
        attachment_events: None,
        hooks: Vec::new(),
        unverified: Vec::new(),
        failure: None,
    };
    if request.strategy == Strategy::Observe {
        return Ok(report);
    }
    let events = backend.attachment_events().ok();
    let pre_ok = report.hook(hooks, Stage::PreRecovery);
    if backend.recovery_interrupted() {
        report.failure = Some("recovery interrupted before USB operation");
    } else if pre_ok {
        let command = backend.snapshot().and_then(|fresh| {
            if !fresh.iter().any(|d| {
                !d.protected
                    && same_attachment(current, d)
                    && same_physical_device(current, d, &fresh)
            }) || fresh.iter().any(|d| {
                d.path != current.path
                    && hubs.iter().any(|hub| downstream(hub, &d.path))
                    && protected(d)
            }) || peer.as_ref().is_some_and(|peer| {
                request.strategy == Strategy::CompanionPowerCycle
                    && fresh.iter().any(|d| &d.path == peer)
            }) {
                return Err(Error::TargetChanged);
            }
            match request.strategy {
                Strategy::DeviceReset => backend.recover(current, Action::DeviceReset),
                Strategy::InterfaceRebind => backend.recover(current, Action::DriverRebind),
                Strategy::WarmReset => {
                    backend
                        .warm_reset(&current.path, Some(current))
                        .map(|evidence| {
                            report.warm_reset = Some(evidence);
                        })
                }
                Strategy::SinglePortPowerCycle => {
                    report.vbus_confirmed = Some(false);
                    backend.single_port_cycle(
                        current,
                        request.timing,
                        report.power.insert(PowerEvidence::default()),
                    )
                }
                Strategy::CompanionPowerCycle => {
                    report.vbus_confirmed = Some(false);
                    backend.companion_cycle(
                        current,
                        request.timing,
                        report.power.insert(PowerEvidence::default()),
                    )
                }
                Strategy::Observe => unreachable!(),
            }
        });
        report.command_succeeded = Some(command.is_ok());
        if let Err(error) = command {
            report.failure = Some(match error {
                Error::Unsupported(reason) => reason,
                Error::TargetChanged => "target changed",
                Error::Io(_) => "native USB operation failed",
            });
        }
    } else {
        report.failure = Some("pre-recovery hook failed");
    }
    if !report.hook(hooks, Stage::PostRecovery) {
        report.failure = Some("post-recovery hook failed");
    }
    if backend.recovery_interrupted() {
        report.failure.get_or_insert("recovery interrupted");
        report.result = ResultStatus::Failed;
        report.unverified.extend([
            "link_stability",
            "application_data_flow",
            "usb_communication_errors",
        ]);
        return Ok(report);
    }
    let mut verification_target = current.clone();
    verification_target.companion = peer.clone();
    report.before_ports = before_ports
        .into_iter()
        .filter(|p| hubs.contains(&p.hub))
        .collect();
    let verification = Verification {
        target: &verification_target,
        before: &before,
        hubs: &hubs,
    };
    let last = verification.run(backend, hooks, &mut report);
    if let Some(events) = events.and_then(|source| source.drain().ok()) {
        let events: Vec<_> = events
            .into_iter()
            .filter(|event| hubs.iter().any(|hub| downstream(hub, &event.path)))
            .collect();
        let mut removed = false;
        for event in &events {
            if event.path == current.path || peer.as_deref() == Some(event.path.as_str()) {
                removed |= event.action == AttachmentAction::Remove && event.path == current.path;
                report.reenumerated |=
                    removed && event.action == AttachmentAction::Add && report.after.is_some();
            } else if !report.affected_ports.contains(&event.path) {
                report.affected_ports.push(event.path.clone());
            }
        }
        report.affected_ports.sort();
        report.attachment_events = Some(events);
    }
    report.result = classify(&report, &last, &verification_target);
    for (verified, item) in [
        (report.after.is_some(), "device_identity"),
        (
            report
                .after
                .as_ref()
                .and_then(|d| d.speed)
                .zip(report.expected)
                .is_some(),
            "link_speed",
        ),
        (report.stable_samples >= 3, "link_stability"),
        (
            report.communication_errors.is_some(),
            "usb_communication_errors",
        ),
        (report.data_flow.is_some(), "application_data_flow"),
        (report.attachment_events.is_some(), "attachment_events"),
        (report.vbus_confirmed != Some(false), "physical_vbus"),
        (
            report
                .warm_reset
                .as_ref()
                .is_none_or(|warm| warm.completion_observed),
            "warm_reset_completion",
        ),
    ] {
        if !verified {
            report.unverified.push(item);
        }
    }
    let stage = match report.result {
        ResultStatus::Recovered => Stage::OnSuccess,
        ResultStatus::Degraded => Stage::OnDegraded,
        ResultStatus::Unverified | ResultStatus::Failed => Stage::OnFailure,
    };
    report.hook(hooks, stage);
    Ok(report)
}
