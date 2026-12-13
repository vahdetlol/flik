use super::Sample;
use std::net::{Ipv4Addr, Ipv6Addr};

/// One round of readings, ordered by interface index.
#[derive(Debug, Default)]
pub struct Network {
    pub interfaces: Vec<NetworkInterface>,
    /// No selection when every link is disconnected.
    pub active_interface_index: Option<u32>,
}

#[derive(Debug)]
pub struct NetworkInterface {
    pub index: u32,
    pub name: String,
    pub kind: NetworkKind,
    pub ipv4_addresses: Vec<Ipv4Addr>,
    pub ipv6_addresses: Vec<Ipv6Addr>,
    pub mac_address: Option<[u8; 6]>,
    pub admin_up: bool,
    pub link_state: LinkState,
    pub carrier: Option<bool>,
    pub connected: bool,
    /// Driver-reported megabits per second from sysfs, when available.
    pub link_speed_mbps: Option<u32>,
    pub traffic: Sample<NetworkTraffic>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NetworkKind {
    Ethernet,
    WiFi,
    /// VPN link types and TUN/TAP interfaces.
    Vpn,
    Loopback,
    Other,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LinkState {
    Unknown,
    NotPresent,
    Down,
    LowerLayerDown,
    Testing,
    Dormant,
    Up,
}

/// Rates and cumulative kernel counters for the current device and counter epoch.
#[derive(Debug)]
pub struct NetworkTraffic {
    /// Rates are absent until two comparable counter readings are available.
    pub download_bytes_per_second: Option<u64>,
    pub upload_bytes_per_second: Option<u64>,
    pub received_bytes: u64,
    pub sent_bytes: u64,
    pub receive_errors: u64,
    pub transmit_errors: u64,
    pub receive_dropped_packets: u64,
    pub transmit_dropped_packets: u64,
}
