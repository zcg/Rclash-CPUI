//! Egress interface selection for TUN mode.
//!
//! On Windows hosts running Hyper-V (`vEthernet (Default Switch)`), VMware, VirtualBox
//! or a third-party VPN TUN adapter, the virtual interface frequently carries a lower
//! route metric than the real Wi-Fi / Ethernet adapter. Kernels that only exclude their
//! own TUN device (`auto-detect-interface`) then bind outbound sockets (especially UDP /
//! Hysteria2 and DNS) to a non-routable internal virtual switch — causing silent blackholes
//! while the loopback controller API stays healthy.
//!
//! This module picks the real physical egress interface and pins `interface-name` in the
//! generated runtime config so outbound sockets bind to a routable adapter.

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdapterCandidate {
    pub name: String,
    pub description: String,
    pub is_up: bool,
    pub has_gateway: bool,
    pub has_private_v4: bool,
    pub metric: u32,
    pub if_type: u32,
}

const IF_TYPE_ETHERNET_CSMACD: u32 = 6;
const IF_TYPE_IEEE80211: u32 = 71;
const IF_TYPE_TUNNEL: u32 = 131;
const IF_TYPE_LOOPBACK: u32 = 24;

pub fn virtual_penalty(name: &str, description: &str, if_type: u32) -> Option<i32> {
    if if_type == IF_TYPE_LOOPBACK {
        return None;
    }
    let hay = format!("{name} {description}").to_ascii_lowercase();
    for bad in [
        "loopback",
        "bluetooth",
        "wan miniport",
        "teredo",
        "isatap",
        "6to4",
        "kernel debug",
        "npcap",
    ] {
        if hay.contains(bad) {
            return None;
        }
    }
    let mut penalty = 0i32;
    if if_type == IF_TYPE_TUNNEL {
        penalty += 500;
    }
    for virt in [
        "default switch",
        "vethernet",
        "hyper-v",
        "vmware",
        "vmnet",
        "virtualbox",
        "host-only",
        "vboxnet",
        "wsl",
        "docker",
        "tun0",
        "mihomo",
        "clash",
        "sing-box",
        "singbox",
        "flclash",
        "meowx",
        "openvpn",
        "wireguard",
        "wintun",
        "tailscale",
        "zerotier",
        "radmin",
        "hamachi",
        "tap-",
        "tunnel",
    ] {
        if hay.contains(virt) {
            penalty += 1000;
            break;
        }
    }
    Some(penalty)
}

pub fn score_candidate(c: &AdapterCandidate) -> Option<u32> {
    if !c.is_up || !c.has_gateway {
        return None;
    }
    let penalty = virtual_penalty(&c.name, &c.description, c.if_type)?;
    let mut score = penalty * 1000 + c.metric.min(900) as i32;
    if c.if_type == IF_TYPE_ETHERNET_CSMACD {
        score -= 20;
    } else if c.if_type == IF_TYPE_IEEE80211 {
        score -= 10;
    }
    if c.has_private_v4 {
        score -= 5;
    }
    Some(score.max(0) as u32)
}

pub fn best_physical_interface(candidates: &[AdapterCandidate]) -> Option<&AdapterCandidate> {
    candidates
        .iter()
        .filter_map(|c| score_candidate(c).map(|s| (s, c)))
        .min_by_key(|(s, _)| *s)
        .map(|(_, c)| c)
}

#[cfg(windows)]
mod imp {
    use super::{best_physical_interface, AdapterCandidate};
    use std::collections::HashMap;
    use std::ffi::OsString;
    use std::net::Ipv4Addr;
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::Foundation::{ERROR_BUFFER_OVERFLOW, NO_ERROR};
    use windows_sys::Win32::NetworkManagement::IpHelper::{
        FreeMibTable, GetAdaptersAddresses, GetIpForwardTable2, GAA_FLAG_INCLUDE_GATEWAYS,
        GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_MULTICAST, IP_ADAPTER_ADDRESSES_LH,
        MIB_IPFORWARD_TABLE2,
    };
    use windows_sys::Win32::NetworkManagement::Ndis::IfOperStatusUp;
    use windows_sys::Win32::Networking::WinSock::{AF_INET, AF_UNSPEC};

    unsafe fn wide_string(ptr: *const u16) -> String {
        if ptr.is_null() {
            return String::new();
        }
        let mut len = 0usize;
        while unsafe { *ptr.add(len) } != 0 {
            len += 1;
        }
        OsString::from_wide(unsafe { std::slice::from_raw_parts(ptr, len) })
            .to_string_lossy()
            .into_owned()
    }

    pub fn candidates() -> Vec<AdapterCandidate> {
        let mut metrics: HashMap<u32, u32> = HashMap::new();
        unsafe {
            let mut table: *mut MIB_IPFORWARD_TABLE2 = std::ptr::null_mut();
            if GetIpForwardTable2(AF_INET, &mut table) == NO_ERROR && !table.is_null() {
                let count = (*table).NumEntries as usize;
                let rows = std::slice::from_raw_parts((*table).Table.as_ptr(), count);
                for row in rows
                    .iter()
                    .filter(|r| r.DestinationPrefix.PrefixLength == 0)
                {
                    let entry = metrics.entry(row.InterfaceIndex).or_insert(u32::MAX);
                    *entry = (*entry).min(row.Metric);
                }
                FreeMibTable(table.cast());
            }
        }

        let mut out = Vec::new();
        let mut size = 16_000u32;
        for _ in 0..4 {
            let mut buf = vec![0u64; (size as usize).div_ceil(8)];
            let head = buf.as_mut_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>();
            let rc = unsafe {
                GetAdaptersAddresses(
                    u32::from(AF_UNSPEC),
                    GAA_FLAG_INCLUDE_GATEWAYS | GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST,
                    std::ptr::null(),
                    head,
                    &mut size,
                )
            };
            if rc == ERROR_BUFFER_OVERFLOW {
                continue;
            }
            if rc != NO_ERROR {
                break;
            }
            unsafe {
                let mut cur = head.as_ref();
                while let Some(adapter) = cur {
                    cur = adapter.Next.as_ref();
                    let if_type: u32 = adapter.IfType;
                    let idx = adapter.Anonymous1.Anonymous.IfIndex;
                    let mut has_private_v4 = false;
                    let mut unicast = adapter.FirstUnicastAddress.as_ref();
                    while let Some(node) = unicast {
                        if !node.Address.lpSockaddr.is_null()
                            && (*node.Address.lpSockaddr).sa_family == AF_INET
                        {
                            let raw = (*node.Address.lpSockaddr).sa_data;
                            let ip = Ipv4Addr::new(
                                raw[2] as u8,
                                raw[3] as u8,
                                raw[4] as u8,
                                raw[5] as u8,
                            );
                            if ip.is_private() && !ip.is_loopback() {
                                has_private_v4 = true;
                            }
                        }
                        unicast = node.Next.as_ref();
                    }
                    out.push(AdapterCandidate {
                        name: wide_string(adapter.FriendlyName),
                        description: wide_string(adapter.Description),
                        is_up: adapter.OperStatus == IfOperStatusUp,
                        has_gateway: !adapter.FirstGatewayAddress.is_null(),
                        has_private_v4,
                        metric: metrics.get(&idx).copied().unwrap_or(500),
                        if_type,
                    });
                }
            }
            break;
        }
        out
    }

    pub fn best_interface_name() -> Option<String> {
        best_physical_interface(&candidates()).map(|c| c.name.clone())
    }

    pub fn interface_fingerprint() -> String {
        match best_interface_name() {
            Some(name) => format!("iface:{name}"),
            None => "iface:none".to_string(),
        }
    }
}

#[cfg(not(windows))]
mod imp {
    pub fn best_interface_name() -> Option<String> {
        None
    }

    pub fn interface_fingerprint() -> String {
        "iface:default".to_string()
    }
}

pub use imp::{best_interface_name, interface_fingerprint};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hyperv_and_vmware_never_beat_real_wifi_even_with_lower_metrics() {
        let candidates = vec![
            AdapterCandidate {
                name: "tun0".into(),
                description: "tun0 Tunnel".into(),
                is_up: true,
                has_gateway: true,
                has_private_v4: true,
                metric: 0,
                if_type: 131,
            },
            AdapterCandidate {
                name: "vEthernet (Default Switch)".into(),
                description: "Hyper-V Virtual Ethernet Adapter".into(),
                is_up: true,
                has_gateway: true,
                has_private_v4: true,
                metric: 15,
                if_type: 6,
            },
            AdapterCandidate {
                name: "VMware Network Adapter VMnet8".into(),
                description: "VMware Virtual Ethernet Adapter".into(),
                is_up: true,
                has_gateway: true,
                has_private_v4: true,
                metric: 35,
                if_type: 6,
            },
            AdapterCandidate {
                name: "WLAN".into(),
                description: "MediaTek Wi-Fi 6E".into(),
                is_up: true,
                has_gateway: true,
                has_private_v4: true,
                metric: 45,
                if_type: 71,
            },
        ];
        assert_eq!(best_physical_interface(&candidates).unwrap().name, "WLAN");
    }

    #[test]
    fn wired_ethernet_preferred_over_wifi_on_equal_metric() {
        let candidates = vec![
            AdapterCandidate {
                name: "Wi-Fi".into(),
                description: "Intel Wireless".into(),
                is_up: true,
                has_gateway: true,
                has_private_v4: true,
                metric: 25,
                if_type: 71,
            },
            AdapterCandidate {
                name: "Ethernet".into(),
                description: "Realtek Gaming".into(),
                is_up: true,
                has_gateway: true,
                has_private_v4: true,
                metric: 25,
                if_type: 6,
            },
        ];
        assert_eq!(
            best_physical_interface(&candidates).unwrap().name,
            "Ethernet"
        );
    }
}

#[cfg(all(test, windows))]
mod live_tests {
    #[test]
    #[ignore]
    fn live_windows_host_picks_wlan_over_virtual_switches() {
        let best = super::imp::best_interface_name();
        println!("LIVE_BEST_EGRESS={:?}", best);
        assert!(best.is_some());
    }
}
