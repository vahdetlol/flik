use super::{Counters, Reading};
use crate::model::{
    Sample, SampleError,
    network::{LinkState, NetworkKind},
};
use std::{
    collections::BTreeMap,
    ffi::{OsString, c_int, c_ulong},
    io,
    mem::size_of,
    net::{Ipv4Addr, Ipv6Addr},
    os::{
        fd::{AsRawFd, FromRawFd, OwnedFd},
        unix::ffi::OsStringExt,
    },
    time::{Duration, Instant},
};

const INVALID_MESSAGE: SampleError = SampleError::InvalidData("rtnetlink verisi geçersiz");
const RTM_NEWLINK: u16 = 16;
const RTM_GETLINK: u16 = 18;
const RTM_NEWADDR: u16 = 20;
const RTM_GETADDR: u16 = 22;
const AF_INET: u8 = 2;
const AF_INET6: u8 = 10;
const ARPHRD_ETHER: u16 = 1;
const IFF_UP: u32 = 1 << 0;
const IFF_LOOPBACK: u32 = 1 << 3;
const IFF_RUNNING: u32 = 1 << 6;

pub(super) struct Link {
    pub name: OsString,
    hardware_type: u16,
    flags: u32,
    link_kind: Vec<u8>,
    pub ipv4_addresses: Vec<Ipv4Addr>,
    pub ipv6_addresses: Vec<Ipv6Addr>,
    pub mac_address: Option<[u8; 6]>,
    pub admin_up: bool,
    pub state: LinkState,
    pub carrier: Option<bool>,
    pub reading: Option<Reading>,
}

impl Link {
    pub fn kind(&self, wifi: bool) -> NetworkKind {
        if self.flags & IFF_LOOPBACK != 0 {
            NetworkKind::Loopback
        } else if wifi {
            NetworkKind::WiFi
        } else if matches!(
            self.link_kind.as_slice(),
            b"wireguard" | b"tun" | b"ovpn" | b"ovpn-dco" | b"xfrm" | b"vti" | b"vti6"
        ) {
            NetworkKind::Vpn
        } else if self.hardware_type == ARPHRD_ETHER {
            NetworkKind::Ethernet
        } else {
            NetworkKind::Other
        }
    }

    pub fn connected(&self) -> bool {
        self.admin_up
            && match self.state {
                LinkState::Up => self.carrier != Some(false),
                LinkState::Unknown => self.carrier.unwrap_or(self.flags & IFF_RUNNING != 0),
                _ => false,
            }
    }
}

pub(super) fn read_interfaces(buffer: &mut Vec<u8>) -> Sample<BTreeMap<u32, Link>> {
    buffer.resize(64 * 1024, 0);
    let mut links = BTreeMap::new();
    dump(buffer, RTM_GETLINK, RTM_NEWLINK, 16, |message| {
        let (index, link) = parse_link(message)?;
        links.insert(index, link);
        Ok(())
    })?;
    dump(buffer, RTM_GETADDR, RTM_NEWADDR, 8, |message| {
        add_address(message, &mut links)
    })?;
    for link in links.values_mut() {
        link.ipv4_addresses.sort_unstable();
        link.ipv4_addresses.dedup();
        link.ipv6_addresses.sort_unstable();
        link.ipv6_addresses.dedup();
    }
    Ok(links)
}

fn parse_link(message: &[u8]) -> Sample<(u32, Link)> {
    const IFLA_ADDRESS: u16 = 1;
    const IFLA_IFNAME: u16 = 3;
    const IFLA_OPERSTATE: u16 = 16;
    const IFLA_LINKINFO: u16 = 18;
    const IFLA_STATS64: u16 = 23;
    const IFLA_CARRIER: u16 = 33;
    const IFLA_INFO_KIND: u16 = 1;

    let Some((header, mut attrs)) = message.split_at_checked(16) else {
        return Err(INVALID_MESSAGE);
    };
    let hardware_type = u16_at(header, 2);
    let index = u32_at(header, 4);
    let flags = u32_at(header, 8);
    let mut name = None;
    let mut mac_address = None;
    let mut link_kind = Vec::new();
    let mut state = LinkState::Unknown;
    let mut carrier = None;
    let mut reading = None;

    while let Some((kind, value)) = next_attr(&mut attrs)? {
        match kind {
            IFLA_IFNAME => {
                let bytes = value.strip_suffix(b"\0").ok_or(INVALID_MESSAGE)?;
                if bytes.is_empty()
                    || bytes.contains(&b'/')
                    || bytes.contains(&0)
                    || matches!(bytes, b"." | b"..")
                {
                    return Err(INVALID_MESSAGE);
                }
                name = Some(OsString::from_vec(bytes.to_vec()));
            }
            IFLA_ADDRESS if hardware_type == ARPHRD_ETHER => mac_address = value.try_into().ok(),
            IFLA_OPERSTATE => {
                state = match value.first().copied() {
                    Some(1) => LinkState::NotPresent,
                    Some(2) => LinkState::Down,
                    Some(3) => LinkState::LowerLayerDown,
                    Some(4) => LinkState::Testing,
                    Some(5) => LinkState::Dormant,
                    Some(6) => LinkState::Up,
                    _ => LinkState::Unknown,
                };
            }
            IFLA_LINKINFO => {
                let mut nested = value;
                while let Some((kind, value)) = next_attr(&mut nested)? {
                    if kind == IFLA_INFO_KIND {
                        link_kind = value.strip_suffix(b"\0").ok_or(INVALID_MESSAGE)?.to_vec();
                    }
                }
            }
            IFLA_STATS64 => {
                let stats = value.get(..64).ok_or(INVALID_MESSAGE)?;
                // Prefix of rtnl_link_stats64. The first two fields count packets.
                reading = Some(Reading {
                    at: Instant::now(),
                    counters: Counters {
                        received_bytes: u64_at(stats, 16),
                        sent_bytes: u64_at(stats, 24),
                        receive_errors: u64_at(stats, 32),
                        transmit_errors: u64_at(stats, 40),
                        receive_dropped_packets: u64_at(stats, 48),
                        transmit_dropped_packets: u64_at(stats, 56),
                    },
                });
            }
            IFLA_CARRIER => carrier = value.first().map(|&byte| byte != 0),
            _ => {}
        }
    }

    Ok((
        index,
        Link {
            name: name.ok_or(INVALID_MESSAGE)?,
            hardware_type,
            flags,
            link_kind,
            ipv4_addresses: Vec::new(),
            ipv6_addresses: Vec::new(),
            mac_address,
            admin_up: flags & IFF_UP != 0,
            state,
            carrier,
            reading,
        },
    ))
}

fn add_address(message: &[u8], links: &mut BTreeMap<u32, Link>) -> Sample<()> {
    const IFA_ADDRESS: u16 = 1;
    const IFA_LOCAL: u16 = 2;

    let (header, mut attrs) = message.split_at_checked(8).ok_or(INVALID_MESSAGE)?;
    let family = header[0];
    let index = u32_at(header, 4);
    let Some(link) = links.get_mut(&index) else {
        return Ok(());
    };
    let mut address = None;
    let mut local = None;
    while let Some((kind, value)) = next_attr(&mut attrs)? {
        match kind {
            IFA_ADDRESS => address = Some(value),
            IFA_LOCAL => local = Some(value),
            _ => {}
        }
    }
    // On point-to-point links IFA_ADDRESS can refer to the remote peer.
    if let Some(bytes) = local.or(address) {
        match family {
            AF_INET => {
                let bytes: [u8; 4] = bytes.try_into().map_err(|_| INVALID_MESSAGE)?;
                link.ipv4_addresses.push(Ipv4Addr::from(bytes));
            }
            AF_INET6 => {
                let bytes: [u8; 16] = bytes.try_into().map_err(|_| INVALID_MESSAGE)?;
                link.ipv6_addresses.push(Ipv6Addr::from(bytes));
            }
            _ => {}
        }
    }
    Ok(())
}

const AF_NETLINK: c_int = 16;
const SOCK_RAW: c_int = 3;
const SOCK_CLOEXEC: c_int = 0o2_000_000;
const NETLINK_ROUTE: c_int = 0;
const MSG_TRUNC: c_int = 0x20;
const MSG_DONTWAIT: c_int = 0x40;
const POLLIN: i16 = 0x01;
const DUMP_TIMEOUT: Duration = Duration::from_millis(100);
const NLMSG_HEADER_LEN: usize = 16;
const RTATTR_HEADER_LEN: usize = 4;
const NLM_F_DUMP_REQUEST: u16 = 0x301;
const NLM_F_DUMP_INTR: u16 = 0x10;
const NLMSG_ERROR: u16 = 2;
const NLMSG_DONE: u16 = 3;
const NLMSG_OVERRUN: u16 = 4;
const SEQUENCE: u32 = 1;

#[repr(C)]
struct SockAddrNl {
    family: u16,
    pad: u16,
    port_id: u32,
    groups: u32,
}

#[repr(C)]
struct PollFd {
    fd: c_int,
    events: i16,
    revents: i16,
}

unsafe extern "C" {
    fn socket(domain: c_int, kind: c_int, protocol: c_int) -> c_int;
    fn sendto(
        fd: c_int,
        bytes: *const u8,
        len: usize,
        flags: c_int,
        address: *const SockAddrNl,
        address_len: u32,
    ) -> isize;
    fn recvfrom(
        fd: c_int,
        bytes: *mut u8,
        len: usize,
        flags: c_int,
        address: *mut SockAddrNl,
        address_len: *mut u32,
    ) -> isize;
    fn poll(fds: *mut PollFd, count: c_ulong, timeout_ms: c_int) -> c_int;
}

fn dump(
    buffer: &mut [u8],
    request_kind: u16,
    reply_kind: u16,
    body_len: usize,
    mut on_message: impl FnMut(&[u8]) -> Sample<()>,
) -> Sample<()> {
    let addr_len = size_of::<SockAddrNl>() as u32;
    let kernel = SockAddrNl {
        family: AF_NETLINK as u16,
        pad: 0,
        port_id: 0,
        groups: 0,
    };
    // SAFETY: socket takes scalar arguments and returns a new descriptor on success.
    let fd = unsafe { socket(AF_NETLINK, SOCK_RAW | SOCK_CLOEXEC, NETLINK_ROUTE) };
    if fd < 0 {
        return Err(io::Error::last_os_error().into());
    }
    // SAFETY: a successful socket() returns an owned descriptor.
    let socket = unsafe { OwnedFd::from_raw_fd(fd) };
    let fd = socket.as_raw_fd();

    // A zeroed ifinfomsg or ifaddrmsg requests every interface or address family.
    let mut request = [0_u8; NLMSG_HEADER_LEN + 16];
    let request = &mut request[..NLMSG_HEADER_LEN + body_len];
    let request_len = request.len();
    request[..4].copy_from_slice(&(request_len as u32).to_ne_bytes());
    request[4..6].copy_from_slice(&request_kind.to_ne_bytes());
    request[6..8].copy_from_slice(&NLM_F_DUMP_REQUEST.to_ne_bytes());
    request[8..12].copy_from_slice(&SEQUENCE.to_ne_bytes());
    // SAFETY: the buffer and sockaddr are initialized and match the given lengths.
    let sent = unsafe {
        sendto(fd, request.as_ptr(), request.len(), MSG_DONTWAIT, &kernel, addr_len)
    };
    if sent < 0 {
        return Err(io::Error::last_os_error().into());
    }
    if sent as usize != request.len() {
        return Err(INVALID_MESSAGE);
    }

    let started = Instant::now();
    loop {
        let remaining = DUMP_TIMEOUT.saturating_sub(started.elapsed());
        if remaining.is_zero() {
            return Err(io::Error::new(io::ErrorKind::TimedOut, "rtnetlink zaman aşımı").into());
        }
        let mut event = PollFd {
            fd,
            events: POLLIN,
            revents: 0,
        };
        let timeout_ms = remaining.as_nanos().div_ceil(1_000_000) as c_int;
        // SAFETY: poll is given one initialized pollfd.
        let ready = unsafe { poll(&mut event, 1, timeout_ms) };
        if ready < 0 {
            let error = io::Error::last_os_error();
            if error.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(error.into());
        }
        if ready == 0 {
            continue;
        }

        let mut sender = SockAddrNl {
            family: 0,
            pad: 0,
            port_id: 0,
            groups: 0,
        };
        let mut sender_len = addr_len;
        // SAFETY: the buffers are writable through the lengths passed to recvfrom.
        let received = unsafe {
            recvfrom(
                fd,
                buffer.as_mut_ptr(),
                buffer.len(),
                MSG_DONTWAIT | MSG_TRUNC,
                &mut sender,
                &mut sender_len,
            )
        };
        if received < 0 {
            let error = io::Error::last_os_error();
            if matches!(error.kind(), io::ErrorKind::Interrupted | io::ErrorKind::WouldBlock) {
                continue;
            }
            return Err(error.into());
        }
        if sender_len != addr_len || sender.family != AF_NETLINK as u16 || sender.port_id != 0 {
            continue;
        }
        let mut datagram = buffer.get(..received as usize).ok_or(INVALID_MESSAGE)?;
        while !datagram.is_empty() {
            let header = datagram.get(..NLMSG_HEADER_LEN).ok_or(INVALID_MESSAGE)?;
            let len = u32_at(header, 0) as usize;
            let kind = u16_at(header, 4);
            let flags = u16_at(header, 6);
            let sequence = u32_at(header, 8);
            let payload = take_frame(&mut datagram, len, NLMSG_HEADER_LEN)?;
            if sequence != SEQUENCE {
                continue;
            }
            if flags & NLM_F_DUMP_INTR != 0 || kind == NLMSG_OVERRUN {
                return Err(
                    io::Error::new(io::ErrorKind::Interrupted, "rtnetlink dökümü kesildi").into()
                );
            }
            match kind {
                NLMSG_DONE => {
                    if !payload.is_empty() {
                        check_status(payload)?;
                    }
                    return Ok(());
                }
                NLMSG_ERROR => check_status(payload)?,
                kind if kind == reply_kind => on_message(payload)?,
                _ => {}
            }
        }
    }
}

fn check_status(payload: &[u8]) -> Sample<()> {
    let status = u32_at(payload.get(..4).ok_or(INVALID_MESSAGE)?, 0) as i32;
    match status {
        0 => Ok(()),
        i32::MIN..=-1 => {
            let errno = status.checked_neg().ok_or(INVALID_MESSAGE)?;
            Err(io::Error::from_raw_os_error(errno).into())
        }
        _ => Err(INVALID_MESSAGE),
    }
}

fn next_attr<'a>(attrs: &mut &'a [u8]) -> Sample<Option<(u16, &'a [u8])>> {
    if attrs.is_empty() {
        return Ok(None);
    }
    let header = attrs.get(..RTATTR_HEADER_LEN).ok_or(INVALID_MESSAGE)?;
    let len = usize::from(u16_at(header, 0));
    let kind = u16_at(header, 2) & 0x3fff;
    Ok(Some((kind, take_frame(attrs, len, RTATTR_HEADER_LEN)?)))
}

fn take_frame<'a>(data: &mut &'a [u8], len: usize, header_len: usize) -> Sample<&'a [u8]> {
    let bytes = *data;
    let payload = bytes.get(header_len..len).ok_or(INVALID_MESSAGE)?;
    // Netlink aligns each message and attribute to four bytes.
    *data = &bytes[len.next_multiple_of(4).min(bytes.len())..];
    Ok(payload)
}

fn u16_at(bytes: &[u8], offset: usize) -> u16 {
    u16::from_ne_bytes(bytes[offset..][..2].try_into().unwrap())
}

fn u32_at(bytes: &[u8], offset: usize) -> u32 {
    u32::from_ne_bytes(bytes[offset..][..4].try_into().unwrap())
}

fn u64_at(bytes: &[u8], offset: usize) -> u64 {
    u64::from_ne_bytes(bytes[offset..][..8].try_into().unwrap())
}
