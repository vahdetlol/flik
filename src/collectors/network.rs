mod rtnetlink;

use super::Collector;
use crate::model::{
    Sample,
    network::{Network, NetworkInterface, NetworkKind, NetworkTraffic},
};
use std::{
    cmp::Reverse,
    collections::HashMap,
    ffi::OsString,
    fs, io,
    os::unix::fs::MetadataExt,
    path::Path,
    time::Instant,
};

#[derive(Default)]
pub(super) struct NetworkCollector {
    baselines: HashMap<u32, Baseline>,
    active_interface_index: Option<u32>,
    netlink_buffer: Vec<u8>,
}

impl Collector for NetworkCollector {
    type Output = Network;

    fn collect(&mut self, _sampled_at: Instant) -> Sample<Network> {
        let links = rtnetlink::read_interfaces(&mut self.netlink_buffer)?;
        let wireless = fs::read("/proc/net/wireless").unwrap_or_default();
        let mut interfaces = Vec::with_capacity(links.len());
        let mut baselines = HashMap::with_capacity(links.len());

        for (index, link) in links {
            let path = Path::new("/sys/class/net").join(&link.name);
            let (device_id, sysfs_wifi, link_speed_mbps, reading) =
                match Sysfs::read(&path, index, link.reading) {
                    Ok(sysfs) => (Some(sysfs.id), sysfs.wifi, sysfs.speed_mbps, sysfs.reading),
                    Err(error) => (None, false, None, link.reading.ok_or(error)),
                };
            let wifi = sysfs_wifi || wireless_has_interface(&wireless, link.name.as_encoded_bytes());
            let kind = link.kind(wifi);
            let connected = link.connected();
            let name = link.name.to_string_lossy().into_owned();
            let identity = Identity {
                name: link.name,
                kind,
                device_id,
            };
            let previous = self
                .baselines
                .remove(&index)
                .filter(|baseline| baseline.identity == identity);
            let traffic = match reading {
                Ok(reading) => {
                    let traffic = reading.traffic(previous.as_ref().map(|old| old.reading));
                    baselines.insert(index, Baseline { identity, reading });
                    Ok(traffic)
                }
                Err(error) => {
                    if let Some(previous) = previous {
                        baselines.insert(index, previous);
                    }
                    Err(error.into())
                }
            };

            interfaces.push(NetworkInterface {
                index,
                name,
                kind,
                ipv4_addresses: link.ipv4_addresses,
                ipv6_addresses: link.ipv6_addresses,
                mac_address: link.mac_address,
                admin_up: link.admin_up,
                link_state: link.state,
                carrier: link.carrier,
                connected,
                link_speed_mbps,
                traffic,
            });
        }

        self.baselines = baselines;
        self.active_interface_index = select_interface(&interfaces, self.active_interface_index);
        Ok(Network {
            interfaces,
            active_interface_index: self.active_interface_index,
        })
    }
}

#[derive(Eq, PartialEq)]
struct Identity {
    name: OsString,
    kind: NetworkKind,
    device_id: Option<(u64, u64)>,
}

struct Baseline {
    identity: Identity,
    reading: Reading,
}

#[derive(Clone, Copy)]
struct Reading {
    at: Instant,
    counters: Counters,
}

#[derive(Clone, Copy)]
struct Counters {
    received_bytes: u64,
    sent_bytes: u64,
    receive_errors: u64,
    transmit_errors: u64,
    receive_dropped_packets: u64,
    transmit_dropped_packets: u64,
}

impl Reading {
    fn traffic(self, previous: Option<Self>) -> NetworkTraffic {
        let counters = self.counters;
        let rates = previous.and_then(|old| {
            let elapsed = self.at.checked_duration_since(old.at)?.as_nanos();
            if elapsed == 0 {
                return None;
            }
            let received = counters.received_bytes.checked_sub(old.counters.received_bytes)?;
            let sent = counters.sent_bytes.checked_sub(old.counters.sent_bytes)?;
            Some((
                bytes_per_second(received, elapsed),
                bytes_per_second(sent, elapsed),
            ))
        });

        NetworkTraffic {
            download_bytes_per_second: rates.map(|(download, _)| download),
            upload_bytes_per_second: rates.map(|(_, upload)| upload),
            received_bytes: counters.received_bytes,
            sent_bytes: counters.sent_bytes,
            receive_errors: counters.receive_errors,
            transmit_errors: counters.transmit_errors,
            receive_dropped_packets: counters.receive_dropped_packets,
            transmit_dropped_packets: counters.transmit_dropped_packets,
        }
    }
}

fn bytes_per_second(bytes: u64, elapsed_nanos: u128) -> u64 {
    let rate = (u128::from(bytes) * 1_000_000_000 + elapsed_nanos / 2) / elapsed_nanos;
    u64::try_from(rate).unwrap_or(u64::MAX)
}

struct Sysfs {
    id: (u64, u64),
    wifi: bool,
    speed_mbps: Option<u32>,
    reading: io::Result<Reading>,
}

impl Sysfs {
    fn read(path: &Path, index: u32, netlink: Option<Reading>) -> io::Result<Self> {
        let id = sysfs_device_id(path, index)?;
        let wifi = path.join("phy80211").exists() || path.join("wireless").is_dir();
        let speed_mbps = read_number::<u32>(&path.join("speed"))
            .ok()
            .filter(|&speed| speed != 0 && speed != u32::MAX);
        // IFLA_STATS64 already has all six counters from one link message.
        // Keep its own timestamp. Older drivers can still use sysfs.
        let reading = match netlink {
            Some(reading) => Ok(reading),
            None => Counters::read(&path.join("statistics")).map(|counters| Reading {
                at: Instant::now(),
                counters,
            }),
        };

        // The name may have been removed or reused while the files were read.
        if sysfs_device_id(path, index)? != id {
            return Err(io::Error::new(io::ErrorKind::NotFound, "Ağ arayüzü değişti"));
        }
        Ok(Self {
            id,
            wifi,
            speed_mbps,
            reading,
        })
    }
}

impl Counters {
    fn read(path: &Path) -> io::Result<Self> {
        let read = |name: &str| read_number::<u64>(&path.join(name));
        Ok(Self {
            received_bytes: read("rx_bytes")?,
            sent_bytes: read("tx_bytes")?,
            receive_errors: read("rx_errors")?,
            transmit_errors: read("tx_errors")?,
            receive_dropped_packets: read("rx_dropped")?,
            transmit_dropped_packets: read("tx_dropped")?,
        })
    }
}

fn sysfs_device_id(path: &Path, index: u32) -> io::Result<(u64, u64)> {
    if read_number::<u32>(&path.join("ifindex"))? != index {
        return Err(io::Error::new(io::ErrorKind::NotFound, "Ağ arayüzü değişti"));
    }
    let metadata = fs::metadata(path)?;
    Ok((metadata.dev(), metadata.ino()))
}

fn read_number<T: std::str::FromStr>(path: &Path) -> io::Result<T> {
    let value = fs::read_to_string(path)?;
    value.trim().parse().map_err(|_| {
        io::Error::new(io::ErrorKind::InvalidData, format!("Geçersiz sayaç: {}", path.display()))
    })
}

fn wireless_has_interface(wireless: &[u8], name: &[u8]) -> bool {
    wireless.split(|&byte| byte == b'\n').skip(2).any(|line| {
        line.splitn(2, |&byte| byte == b':')
            .next()
            .is_some_and(|interface| interface.trim_ascii() == name)
    })
}

fn select_interface(interfaces: &[NetworkInterface], previous_index: Option<u32>) -> Option<u32> {
    interfaces
        .iter()
        .filter(|interface| interface.connected)
        .max_by_key(|interface| {
            let (rate, total) = interface.traffic.as_ref().map_or((0, 0), |traffic| {
                let rate = traffic
                    .download_bytes_per_second
                    .unwrap_or(0)
                    .saturating_add(traffic.upload_bytes_per_second.unwrap_or(0));
                (rate, traffic.received_bytes.saturating_add(traffic.sent_bytes))
            });
            (
                interface.kind != NetworkKind::Loopback,
                !interface.ipv4_addresses.is_empty() || !interface.ipv6_addresses.is_empty(),
                rate,
                previous_index == Some(interface.index),
                total,
                Reverse(interface.index),
            )
        })
        .map(|interface| interface.index)
}
