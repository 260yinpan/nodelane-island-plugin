//! Windows 主出口接口的本地快照、流量统计与按需外网查询。

mod binding;
mod lookup;
mod traffic;

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use windows::Win32::{
    NetworkManagement::{
        IpHelper::{
            GetBestInterfaceEx, GetBestRoute2, GetIfEntry2, IF_TYPE_SOFTWARE_LOOPBACK, MIB_IF_ROW2,
            MIB_IPFORWARD_ROW2,
        },
        Ndis::IfOperStatusUp,
    },
    Networking::WinSock::{AF_INET, AF_INET6, SOCKADDR_INET},
};

struct Sample {
    id: String,
    name: String,
    ip: IpAddr,
    sent: u64,
    received: u64,
    link: Option<u64>,
}

fn current() -> Option<Sample> {
    // 仅在本机查路由，不向目标发包。双栈优先 IPv4，只取一个出口，避免叠加隧道和物理网卡。
    [
        IpAddr::V4(Ipv4Addr::new(1, 1, 1, 1)),
        IpAddr::V6(Ipv6Addr::new(0x2606, 0x4700, 0x4700, 0, 0, 0, 0, 0x1111)),
    ]
    .into_iter()
    .find_map(route)
}

fn route(destination: IpAddr) -> Option<Sample> {
    let target = SOCKADDR_INET::from(SocketAddr::new(destination, 0));
    let mut index = 0;
    let mut route = MIB_IPFORWARD_ROW2::default();
    let mut source = SOCKADDR_INET::default();
    // SAFETY: SOCKADDR_INET 的地址族与 SOCKADDR 共用前缀，输出缓冲区均为对应的完整结构。
    let ip = unsafe {
        if GetBestInterfaceEx((&raw const target).cast(), &mut index) != 0
            || GetBestRoute2(None, index, None, &target, 0, &mut route, &mut source).is_err()
            || route.Loopback
        {
            return None;
        }
        match source.si_family {
            AF_INET => IpAddr::V4(source.Ipv4.sin_addr.into()),
            AF_INET6 => IpAddr::V6(source.Ipv6.sin6_addr.into()),
            _ => return None,
        }
    };
    let mut row = MIB_IF_ROW2 {
        InterfaceLuid: route.InterfaceLuid,
        ..Default::default()
    };
    // SAFETY: 用刚取得的 LUID 定位网卡；切网期间接口可能已经消失。
    if unsafe { GetIfEntry2(&mut row) }.is_err()
        || row.OperStatus != IfOperStatusUp
        || row.Type == IF_TYPE_SOFTWARE_LOOPBACK
        || ip.is_unspecified()
        || ip.is_loopback()
    {
        return None;
    }
    let end = row
        .Alias
        .iter()
        .position(|&c| c == 0)
        .unwrap_or(row.Alias.len());
    Some(Sample {
        id: format!("{:?}:{:?}", row.InterfaceGuid, row.NetworkGuid),
        name: String::from_utf16_lossy(&row.Alias[..end]),
        ip,
        sent: row.OutOctets,
        received: row.InOctets,
        link: match row.ReceiveLinkSpeed {
            0 | u64::MAX => None,
            speed => Some(speed),
        },
    })
}
