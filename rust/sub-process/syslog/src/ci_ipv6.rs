use super::bind_udp;
use socket2::SockRef;
use std::net::{Ipv4Addr, Ipv6Addr};

#[tokio::test]
async fn ipv6_only_dgram() {
    let v6 = bind_udp((Ipv6Addr::LOCALHOST, 0).into()).unwrap();
    assert!(SockRef::from(&v6).only_v6().unwrap());
    let port = v6.local_addr().unwrap().port();
    let v4 = bind_udp((Ipv4Addr::LOCALHOST, port).into()).unwrap();
    assert_eq!(v4.local_addr().unwrap().ip(), Ipv4Addr::LOCALHOST);
    assert_eq!(v4.local_addr().unwrap().port(), port);
    assert!(v6.local_addr().unwrap().is_ipv6());
}
