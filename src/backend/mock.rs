use crate::{
    backend::{Backend, Capabilities, Clock, Error, Support},
    model::{Device, Speed},
    recovery::Action,
    topology::{
        Link, Mapping, Port, PortStatus, PowerEvidence, PowerStep, PowerTiming, WarmReset, cycle,
    },
};
use serde::Serialize;
use std::{
    collections::{BTreeMap, VecDeque},
    io,
    time::Duration,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum State {
    Disconnected,
    Enumerating,
    Connected,
    Degraded,
    Resetting,
    PowerOff,
    Recovering,
    Failed,
}

#[derive(Default)]
pub struct VirtualClock(Duration);
impl Clock for VirtualClock {
    fn now(&self) -> Duration {
        self.0
    }
    fn sleep(&mut self, duration: Duration) {
        self.0 = self.0.saturating_add(duration);
    }
}

pub struct Node {
    pub device: Device,
    pub state: State,
    pub target_speed: Speed,
    pub permanent_fault: bool,
    pub move_to_companion: bool,
    pub communication_errors: u32,
}

pub struct Mock {
    pub nodes: BTreeMap<String, Node>,
    pub clock: VirtualClock,
    pub port: bool,
    pub power: bool,
    pub reset: bool,
    pub reset_retrains: bool,
    pub fault_recurs: bool,
    pub rebind: bool,
    pub vbus_confirmed: bool,
    pub permitted: bool,
    pub transitions: VecDeque<(String, State)>,
    changed: bool,
    verification_traffic: Option<String>,
    pub ports: Vec<Port>,
    pub power_commands: Vec<&'static str>,
    pub fail_second_power_off: bool,
    pub disturbed_neighbor: Option<String>,
}

impl Default for Mock {
    fn default() -> Self {
        Self {
            nodes: BTreeMap::new(),
            clock: VirtualClock::default(),
            port: true,
            power: true,
            reset: true,
            reset_retrains: false,
            fault_recurs: false,
            rebind: true,
            vbus_confirmed: true,
            permitted: true,
            transitions: VecDeque::new(),
            changed: false,
            verification_traffic: None,
            ports: Vec::new(),
            power_commands: Vec::new(),
            fail_second_power_off: false,
            disturbed_neighbor: None,
        }
    }
}

impl Mock {
    pub fn insert(&mut self, device: Device, target_speed: Speed) {
        let path = device.path.clone();
        self.nodes.insert(
            path.clone(),
            Node {
                device,
                state: State::Enumerating,
                target_speed,
                permanent_fault: false,
                move_to_companion: false,
                communication_errors: 0,
            },
        );
        self.set_state(&path, State::Enumerating);
        self.set_state(&path, State::Connected);
    }

    pub fn set_state(&mut self, path: &str, state: State) {
        if let Some(node) = self.nodes.get_mut(path) {
            node.state = state;
            if self.transitions.len() == 256 {
                self.transitions.pop_front();
            }
            self.transitions.push_back((path.to_owned(), state));
            self.changed = true;
        }
    }

    pub fn fallback(&mut self, path: &str) {
        if let Some(node) = self.nodes.get_mut(path) {
            node.device.speed = Some(Speed::High);
        }
        self.set_state(path, State::Degraded);
    }

    pub fn communication_error(&mut self, path: &str) {
        if let Some(node) = self.nodes.get_mut(path) {
            node.communication_errors = node.communication_errors.saturating_add(1);
        }
        self.changed = true;
    }
}

impl Backend for Mock {
    fn ports(&self, _: &[Device]) -> Result<Vec<Port>, Error> {
        Ok(self.ports.clone())
    }

    fn warm_reset_supported(&self, device: &Device) -> bool {
        self.port && self.permitted && device.speed.is_some_and(|speed| speed >= Speed::Super)
    }

    fn warm_reset(&mut self, path: &str, target: Option<&Device>) -> Result<WarmReset, Error> {
        let status = PortStatus {
            connected: false,
            enabled: false,
            powered: true,
            link: Some(Link::RxDetect),
            change: 0,
        };
        let before = self
            .ports
            .iter()
            .find(|p| p.path == path)
            .and_then(|p| p.status)
            .unwrap_or(status);
        if let Some(target) = target {
            self.recover(target, Action::PortReset)?;
        }
        let after = if target.is_some() {
            PortStatus {
                connected: true,
                enabled: true,
                link: Some(Link::U0),
                change: 0x20,
                ..before
            }
        } else {
            PortStatus {
                change: 0x20,
                ..before
            }
        };
        Ok(WarmReset {
            before,
            after: Some(after),
            completion_observed: true,
            link_operational: target.is_some(),
        })
    }

    fn companion_cycle(
        &mut self,
        device: &Device,
        timing: PowerTiming,
        evidence: &mut PowerEvidence,
    ) -> Result<(), Error> {
        let selected = self
            .ports
            .iter()
            .position(|p| p.path == device.path && p.mapping == Mapping::Verified)
            .ok_or(Error::Unsupported("unverified mock port"))?;
        let peer = self
            .ports
            .iter()
            .position(|p| {
                Some(&p.path) == self.ports[selected].companion.as_ref()
                    && p.mapping == Mapping::Verified
                    && p.companion.as_ref() == Some(&device.path)
            })
            .ok_or(Error::Unsupported("unverified mock peer"))?;
        self.power_commands.clear();
        let mut changed = [false; 2];
        let operation = cycle(timing.usb3_first, |step| -> Result<(), Error> {
            let (index, port, powered, label) = match step {
                PowerStep::Usb2Off => (0, selected, false, "usb2-off"),
                PowerStep::Usb3Off => (1, peer, false, "usb3-off"),
                PowerStep::Usb2On => (0, selected, true, "usb2-on"),
                PowerStep::Usb3On => (1, peer, true, "usb3-on"),
                PowerStep::Hold => {
                    evidence.off_observed = true;
                    self.clock.sleep(timing.off);
                    if let Some(path) = &self.disturbed_neighbor {
                        evidence.affected_ports.push(path.clone());
                        if let Some(node) = self.nodes.get_mut(path) {
                            node.device.address = node.device.address.saturating_add(1);
                        }
                    }
                    return Ok(());
                }
            };
            if powered && !changed[index] {
                return Ok(());
            }
            self.power_commands.push(label);
            changed[index] = true;
            if let Some(status) = &mut self.ports[port].status {
                status.powered = powered;
            }
            if step == PowerStep::Usb3Off && self.fail_second_power_off {
                return Err(io::Error::other("simulated switch failure").into());
            }
            Ok(())
        });
        evidence.on_observed = [selected, peer]
            .into_iter()
            .all(|port| self.ports[port].status.is_some_and(|status| status.powered));
        operation?;
        if !evidence.affected_ports.is_empty() {
            return Err(Error::Unsupported("neighbor changed during power cycle"));
        }
        self.recover(device, Action::PowerCycle)?;
        self.clock.sleep(timing.settle);
        Ok(())
    }

    fn communication_errors(&self, device: &Device, _: Duration) -> Result<Option<u64>, Error> {
        Ok(self
            .nodes
            .get(&device.path)
            .map(|node| u64::from(node.communication_errors)))
    }

    fn snapshot(&self) -> Result<Vec<Device>, Error> {
        Ok(self
            .nodes
            .values()
            .filter(|n| matches!(n.state, State::Connected | State::Degraded | State::Failed))
            .map(|n| n.device.clone())
            .collect())
    }

    fn capabilities(&self, _: Option<&Device>) -> Capabilities {
        use Support::*;
        let support = |available: bool| {
            if !available {
                Unsupported
            } else if self.permitted {
                Supported
            } else {
                PermissionRequired
            }
        };
        Capabilities {
            discovery: Supported,
            events: Supported,
            device_reset: support(self.reset),
            driver_rebind: support(self.rebind),
            hub_recovery: Unsupported,
            port_reset: support(self.port),
            power_cycle: support(self.power),
            urb_counter: Supported,
            usbmon: Unsupported,
            kernel_log: Unsupported,
            ftrace: Unsupported,
            xhci_trace: Unsupported,
        }
    }

    fn wait(&mut self, timeout: Duration) -> Result<bool, Error> {
        let changed = std::mem::take(&mut self.changed);
        if !changed {
            self.clock.sleep(timeout);
        }
        Ok(changed)
    }

    fn communication_fault(&self, device: &Device, _: Duration) -> Result<bool, Error> {
        Ok(self
            .nodes
            .get(&device.path)
            .is_some_and(|node| node.communication_errors >= 3))
    }

    fn verification_pause(&mut self, duration: Duration) {
        self.clock.sleep(duration);
        if let Some(node) = self
            .verification_traffic
            .as_ref()
            .and_then(|path| self.nodes.get_mut(path))
        {
            node.device.urb_count = node.device.urb_count.map(|count| count.saturating_add(1));
        }
    }

    fn power_loss_confirmed(&self) -> bool {
        self.vbus_confirmed
    }

    fn recover(&mut self, device: &Device, action: Action) -> Result<(), Error> {
        let caps = self.capabilities(Some(device));
        let support = match action {
            Action::DeviceReset => caps.device_reset,
            Action::DriverRebind => caps.driver_rebind,
            Action::PortReset => caps.port_reset,
            Action::PowerCycle => caps.power_cycle,
            _ => Support::Unsupported,
        };
        if support == Support::PermissionRequired {
            return Err(io::Error::from(io::ErrorKind::PermissionDenied).into());
        }
        if support != Support::Supported || device.protected {
            return Err(Error::Unsupported("mock action"));
        }
        let path = &device.path;
        self.set_state(
            path,
            if action == Action::PowerCycle {
                State::PowerOff
            } else {
                State::Resetting
            },
        );
        self.clock.sleep(Duration::from_millis(50));
        self.set_state(path, State::Recovering);
        let mut node = self.nodes.remove(path).ok_or(Error::TargetChanged)?;
        if node.permanent_fault {
            self.nodes.insert(path.clone(), node);
            self.set_state(path, State::Failed);
            return Err(io::Error::other("simulated physical fault").into());
        }
        node.communication_errors = if self.fault_recurs { 3 } else { 0 };
        if matches!(action, Action::PortReset | Action::PowerCycle)
            || (action == Action::DeviceReset && self.reset_retrains)
        {
            node.device.speed = Some(node.target_speed);
            node.device.address = node.device.address.saturating_add(1);
            if node.move_to_companion
                && let Some(peer) = node.device.companion.take()
                && !self.nodes.contains_key(&peer)
                && let Some((bus, _)) = peer.split_once('-')
                && let Ok(bus) = bus.parse()
            {
                node.device.companion = Some(path.clone());
                node.device.bus = bus;
                node.device.root = format!("usb{bus}");
                node.device.parent = Some(
                    peer.rsplit_once('.')
                        .map_or_else(|| node.device.root.clone(), |(p, _)| p.to_owned()),
                );
                node.device.path = peer;
            }
        }
        node.device.urb_count = node.device.urb_count.map(|count| count.saturating_add(1));
        let next_path = node.device.path.clone();
        self.nodes.insert(next_path.clone(), node);
        self.set_state(&next_path, State::Connected);
        self.verification_traffic = Some(next_path);
        Ok(())
    }
}
