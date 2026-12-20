use super::i18n::tr;
use super::{
    charts::{Chart, Scale, Series},
    components::*,
    navigation::Page,
    theme::*,
};
use crate::model::network::{NetworkInterface, NetworkKind};
use egui::Ui;

pub fn show(
    ui: &mut Ui,
    latest: Option<&crate::sampling::Update>,
    detail: bool,
    prefs: &crate::config::Preferences,
) {
    let reading = latest.map(|u| &u.snapshot.network);
    let data = reading.and_then(|r| r.as_ref().ok());
    let active = data.and_then(|net| {
        net.interfaces
            .iter()
            .find(|nic| Some(nic.index) == net.active_interface_index)
    });
    heading(
        ui,
        Page::Network,
        active.map_or("", |nic| nic.name.as_str()),
        "",
    );
    let Some(net) = sample(ui, reading) else {
        return;
    };
    let Some(update) = latest else { return };
    let plot = |ui: &mut Ui, nic: &NetworkInterface| {
        Chart {
            history: &update.history,
            series: &[
                Series {
                    name: tr("Download"),
                    color: palette().memory,
                    value: &|p| p.traffic(nic.index)[0],
                    area: true,
                },
                Series {
                    name: tr("Upload"),
                    color: palette().accent,
                    value: &|p| p.traffic(nic.index)[1],
                    area: false,
                },
            ],
            scale: Scale::Rate {
                bits: prefs.rates_in_bits,
            },
            grid: detail && prefs.grid,
        }
        .show(ui, if detail { 155.0 } else { 56.0 });
        ui.horizontal_wrapped(|ui| {
            ui.colored_label(palette().memory, tr("Download"));
            ui.colored_label(palette().accent, tr("Upload"));
        });
    };
    if net.interfaces.is_empty() {
        empty(ui, tr("No network interfaces detected."));
    } else if detail {
        for nic in &net.interfaces {
            let kind = match nic.kind {
                NetworkKind::Ethernet => "Ethernet",
                NetworkKind::WiFi => "Wi-Fi",
                NetworkKind::Vpn => "VPN",
                NetworkKind::Loopback => tr("Loopback"),
                NetworkKind::Other => tr("Other"),
            };
            let state = if nic.connected {
                tr("Connected")
            } else {
                tr("Disconnected")
            };
            section(ui, &format!("{} · {kind} · {state}", nic.name));
            for addr in &nic.ipv4_addresses {
                metric(ui, "IPv4", addr.to_string());
            }
            for addr in &nic.ipv6_addresses {
                metric(ui, "IPv6", addr.to_string());
            }
            metric(
                ui,
                tr("Link speed"),
                optional(nic.link_speed_mbps, |v| format!("{v} Mbps")),
            );
            plot(ui, nic);
            traffic(ui, nic, true, prefs.rates_in_bits);
        }
    } else if let Some(nic) = active {
        plot(ui, nic);
        traffic(ui, nic, false, prefs.rates_in_bits);
    } else {
        empty(ui, tr("No active connection."));
    }
}

fn traffic(ui: &mut Ui, nic: &NetworkInterface, detail: bool, bits: bool) {
    let Some(t) = sample(ui, Some(&nic.traffic)) else {
        return;
    };
    if t.download_bytes_per_second.is_none() && t.upload_bytes_per_second.is_none() {
        loading(ui, tr("Waiting for comparable counters…"));
    }
    metrics(
        ui,
        [
            (
                tr("Download"),
                rate(t.download_bytes_per_second.map(|n| n as f64), bits),
            ),
            (
                tr("Upload"),
                rate(t.upload_bytes_per_second.map(|n| n as f64), bits),
            ),
            (tr("Received"), bytes(t.received_bytes)),
            (tr("Sent"), bytes(t.sent_bytes)),
        ],
    );
    if detail {
        metrics(
            ui,
            [
                (tr("RX errors"), t.receive_errors.to_string()),
                (tr("TX errors"), t.transmit_errors.to_string()),
                (tr("RX dropped"), t.receive_dropped_packets.to_string()),
                (tr("TX dropped"), t.transmit_dropped_packets.to_string()),
            ],
        );
    }
}
