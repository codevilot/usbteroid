use crate::model::{Device, Speed, same_physical_device};
use serde::Serialize;
use std::{
    collections::{BTreeMap, VecDeque},
    time::Duration,
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub enum EventKind {
    Connected,
    Disconnected,
    SpeedChanged,
    Unstable,
}

#[derive(Debug, Clone, Serialize)]
pub struct Event {
    pub elapsed_ms: u64,
    pub path: String,
    pub kind: EventKind,
    pub previous_speed: Option<Speed>,
    pub prior_peak_speed: Option<Speed>,
    pub speed: Option<Speed>,
}

#[derive(Default)]
pub struct Monitor {
    current: BTreeMap<String, Device>,
    history: BTreeMap<String, (Device, Speed)>,
    events: VecDeque<Event>,
}

impl Monitor {
    pub fn update(&mut self, snapshot: Vec<Device>, now: Duration) -> Vec<Event> {
        let mut changes = Vec::new();
        let elapsed_ms = u64::try_from(now.as_millis()).unwrap_or(u64::MAX);
        let snapshot: BTreeMap<_, _> = snapshot
            .into_iter()
            .map(|device| (device.path.clone(), device))
            .collect();
        for old in self.current.values() {
            if !snapshot
                .get(&old.path)
                .is_some_and(|d| same_attachment(old, d))
            {
                changes.push(Event {
                    elapsed_ms,
                    path: old.path.clone(),
                    kind: EventKind::Disconnected,
                    previous_speed: old.speed,
                    prior_peak_speed: None,
                    speed: None,
                });
            }
        }
        let mut counts = BTreeMap::new();
        for id in snapshot.values().filter_map(Device::identity) {
            *counts.entry(id).or_insert(0usize) += 1;
        }
        for new in snapshot.values() {
            let old = self
                .current
                .get(&new.path)
                .filter(|d| same_attachment(d, new));
            let kind = match old {
                None => EventKind::Connected,
                Some(old) if old.speed != new.speed => EventKind::SpeedChanged,
                _ => continue,
            };
            let prior_peak_speed = if new.identity().and_then(|id| counts.get(&id)) == Some(&1) {
                self.history_candidates(new)
                    .filter(|(old, _)| old.tracks(new))
                    .map(|(_, speed)| *speed)
                    .max()
            } else {
                None
            };
            changes.push(Event {
                elapsed_ms,
                path: new.path.clone(),
                kind,
                previous_speed: old.and_then(|d| d.speed),
                prior_peak_speed,
                speed: new.speed,
            });
            if changes
                .last()
                .is_some_and(|e| e.kind == EventKind::Connected)
                && self
                    .events
                    .iter()
                    .rev()
                    .take_while(|e| elapsed_ms.saturating_sub(e.elapsed_ms) <= 10_000)
                    .filter(|e| e.path == new.path && e.kind == EventKind::Disconnected)
                    .count()
                    >= 2
            {
                changes.push(Event {
                    elapsed_ms,
                    path: new.path.clone(),
                    kind: EventKind::Unstable,
                    previous_speed: None,
                    prior_peak_speed,
                    speed: new.speed,
                });
            }
        }
        self.history.retain(|_, (d, _)| {
            d.identity()
                .and_then(|id| counts.get(&id))
                .is_none_or(|count| *count == 1)
        });
        for device in snapshot.values() {
            if let Some(speed) = device.speed
                && device.identity().and_then(|id| counts.get(&id)) == Some(&1)
                && (self.history.len() < 2048 || self.history.contains_key(&device.path))
            {
                let best = self
                    .history_candidates(device)
                    .filter(|(old, _)| old.tracks(device))
                    .fold(speed, |best, (_, speed)| best.max(*speed));
                self.history
                    .insert(device.path.clone(), (device.clone(), best));
            }
        }
        for event in &changes {
            if self.events.len() == 256 {
                self.events.pop_front();
            }
            self.events.push_back(event.clone());
        }
        self.current = snapshot;
        changes
    }

    pub fn best_speed(&self, device: &Device, snapshot: &[Device]) -> Option<Speed> {
        self.history_candidates(device)
            .filter(|(old, _)| same_physical_device(old, device, snapshot))
            .map(|(_, speed)| *speed)
            .max()
    }

    fn history_candidates(&self, device: &Device) -> impl Iterator<Item = &(Device, Speed)> {
        self.history.get(&device.path).into_iter().chain(
            device
                .companion
                .as_ref()
                .and_then(|path| self.history.get(path)),
        )
    }

    pub fn events(&self) -> &VecDeque<Event> {
        &self.events
    }
}

fn same_attachment(before: &Device, after: &Device) -> bool {
    before.path == after.path
        && before.bus == after.bus
        && before.address == after.address
        && before.vid == after.vid
        && before.pid == after.pid
        && before.serial == after.serial
}
