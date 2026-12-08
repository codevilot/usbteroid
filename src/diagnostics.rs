use crate::model::{Confidence, Device, Speed, Status};
use serde::Serialize;
use std::collections::BTreeMap;

#[derive(Debug, Serialize)]
pub struct Assessment {
    pub current: Option<Speed>,
    pub device_max: Option<Speed>,
    pub path_limit: Option<Speed>,
    pub companion_path_limit: Option<Speed>,
    pub expected: Option<Speed>,
    pub confidence: Confidence,
    pub status: Status,
    pub suspected_fallback: bool,
}

pub fn ancestors<'a>(device: &Device, snapshot: &'a [Device]) -> Vec<&'a Device> {
    let mut result: Vec<&Device> = Vec::new();
    let mut parent = device.parent.as_deref();
    while let Some(path) = parent {
        let Some(hub) = snapshot.iter().find(|d| d.path == path) else {
            break;
        };
        if result.iter().any(|d| d.path == hub.path) {
            break;
        }
        result.push(hub);
        parent = hub.parent.as_deref();
    }
    result
}

pub fn assess(
    device: &Device,
    snapshot: &[Device],
    history: Option<Speed>,
    configured: Option<Speed>,
) -> Assessment {
    let chain = ancestors(device, snapshot);
    let path_limit = chain.iter().filter_map(|hub| hub.speed).min();
    let complete = chain
        .last()
        .is_some_and(|hub| hub.path == device.root && hub.parent.is_none())
        && chain.iter().all(|hub| hub.speed.is_some());
    let companion_path_limit = companion_limit(device, snapshot);
    let target = configured.or_else(|| history.max(device.advertised));
    let expected = target
        .zip(path_limit.max(companion_path_limit))
        .map(|(target, path)| target.min(path));
    // The USB 2 companion of an otherwise SuperSpeed path can mask a fallback.
    // Without a proven companion mapping, report a suspicion and keep recovery disabled.
    let fallback = matches!((target, device.speed, path_limit),
        (Some(target), Some(current), Some(limit)) if target >= Speed::Super && current < Speed::Super && limit < Speed::Super);
    let confidence = if expected.is_none() {
        Confidence::Unknown
    } else if (fallback && companion_path_limit.is_none_or(|speed| speed < Speed::Super))
        || !complete
    {
        Confidence::Low
    } else if configured.is_some() {
        Confidence::Confirmed
    } else if history.is_some_and(|speed| expected.is_some_and(|expected| speed >= expected)) {
        Confidence::High
    } else {
        Confidence::Medium
    };
    let status = if fallback
        || matches!((device.speed, expected), (Some(actual), Some(expected)) if actual < expected)
    {
        Status::Degraded
    } else if device.protected {
        Status::Protected
    } else if device.speed.is_some() && expected.is_some() {
        Status::Healthy
    } else {
        Status::Unknown
    };
    Assessment {
        current: device.speed,
        device_max: device.advertised,
        path_limit,
        companion_path_limit,
        expected,
        confidence,
        status,
        suspected_fallback: fallback,
    }
}

fn companion_limit(device: &Device, snapshot: &[Device]) -> Option<Speed> {
    let peer = device.companion.as_deref()?;
    let controller = device.controller.as_deref()?;
    if snapshot.iter().any(|d| d.path == peer) {
        return None;
    }
    let (bus, _) = peer.split_once('-')?;
    let root = format!("usb{bus}");
    let parent = peer
        .rsplit_once('.')
        .map_or(root.as_str(), |(parent, _)| parent);
    let hub = snapshot.iter().find(|d| {
        d.path == parent && d.class == 9 && d.controller.as_deref() == Some(controller)
    })?;
    let chain = ancestors(hub, snapshot);
    let last = chain.last().copied().unwrap_or(hub);
    if last.path != root || last.parent.is_some() {
        return None;
    }
    let mut limit = hub.speed?;
    for upstream in chain {
        limit = limit.min(upstream.speed?);
    }
    Some(limit)
}

#[derive(Debug, Serialize)]
pub struct SharedPath {
    pub hub: Option<String>,
    pub controller: Option<String>,
    pub devices: Vec<String>,
}

pub fn common_paths(affected: &[&Device], snapshot: &[Device]) -> Vec<SharedPath> {
    let mut groups = BTreeMap::<(Option<String>, Option<String>), Vec<String>>::new();
    for device in affected {
        for parent in ancestors(device, snapshot) {
            groups
                .entry((Some(parent.path.clone()), parent.controller.clone()))
                .or_default()
                .push(device.path.clone());
        }
        if let Some(controller) = &device.controller {
            groups
                .entry((None, Some(controller.clone())))
                .or_default()
                .push(device.path.clone());
        }
    }
    groups
        .into_iter()
        .filter(|(_, devices)| devices.len() > 1)
        .map(|((hub, controller), devices)| SharedPath {
            hub,
            controller,
            devices,
        })
        .collect()
}
