use md5::{Digest, Md5};
use netnexus_radius::{wire::*, Radius};
use serde_json::json;
use std::{net::Ipv6Addr, time::Duration};
use tokio::{net::UdpSocket, time::timeout};

const SECRET: &[u8] = b"radius-secret";
const PREFIX: &str = "2001:db8:100::/64";

async fn exchange(host: &str, port: u16, query: Vec<u8>, code: u8) -> Vec<u8> {
    let socket = UdpSocket::bind((host, 0)).await.unwrap();
    socket.connect((host, port)).await.unwrap();
    let request = Packet::parse(&query).unwrap();
    socket.send(&query).await.unwrap();
    let mut bytes = vec![0; 4096];
    let size = socket.recv(&mut bytes).await.unwrap();
    bytes.truncate(size);
    let reply = Packet::parse(&bytes).unwrap();
    assert_eq!(reply.id, request.id);
    assert_eq!(reply.code, code);
    assert!(client::authentic_response(&request, &reply, SECRET));
    bytes
}

fn nas(attrs: &mut Attributes, v6: bool) {
    if v6 {
        attrs
            .push(NAS_IPV6_ADDRESS, &Ipv6Addr::LOCALHOST.octets())
            .unwrap();
    } else {
        attrs.push(NAS_IP_ADDRESS, &[127, 0, 0, 1]).unwrap();
    }
}

fn pap(id: u8, password: &str, v6: bool) -> Vec<u8> {
    let nonce = [id; 16];
    let mut attrs = Attributes::default();
    attrs.push(USER_NAME, b"demo").unwrap();
    attrs
        .push(
            USER_PASSWORD,
            &client::pap(password.as_bytes(), SECRET, &nonce).unwrap(),
        )
        .unwrap();
    nas(&mut attrs, v6);
    client::request(ACCESS_REQUEST, id, attrs, SECRET, Some(nonce), false).unwrap()
}

fn chap() -> Vec<u8> {
    let mut attrs = Attributes::default();
    attrs.push(USER_NAME, b"chap").unwrap();
    let challenge = [0x42; 16];
    let mut response = vec![7];
    response.extend(
        Md5::new()
            .chain_update([7])
            .chain_update(b"chap")
            .chain_update(challenge)
            .finalize(),
    );
    attrs.push(CHAP_PASSWORD, &response).unwrap();
    attrs.push(CHAP_CHALLENGE, &challenge).unwrap();
    nas(&mut attrs, false);
    client::request(ACCESS_REQUEST, 13, attrs, SECRET, Some([13; 16]), false).unwrap()
}

fn session(id: &str) -> Attributes {
    let mut attrs = Attributes::default();
    attrs.push(ACCT_SESSION_ID, id.as_bytes()).unwrap();
    attrs
}

async fn exercise(server: &Radius, host: &str, [auth, accounting, dynamic]: [u16; 3]) {
    let v6 = host == "::1";
    let address = [10, 10, 10, 10];
    let prefix = encode_prefix(PREFIX).unwrap();
    let (kind, value) = if v6 {
        (FRAMED_IPV6_PREFIX, prefix.as_slice())
    } else {
        (FRAMED_IP_ADDRESS, address.as_slice())
    };
    let response = exchange(
        host,
        auth,
        pap(if v6 { 41 } else { 11 }, "demo", v6),
        ACCESS_ACCEPT,
    )
    .await;
    assert_eq!(Packet::parse(&response).unwrap().value(kind), Some(value));
    if !v6 {
        exchange(host, auth, pap(12, "wrong-password", false), ACCESS_REJECT).await;
        exchange(host, auth, chap(), ACCESS_ACCEPT).await;
    }
    let sid = if v6 { "sess-v6-1001" } else { "sess-1001" };
    let mut attrs = session(sid);
    attrs.push(ACCT_STATUS_TYPE, &1u32.to_be_bytes()).unwrap();
    attrs.push(USER_NAME, b"demo").unwrap();
    attrs
        .push(NAS_PORT, &(if v6 { 10u32 } else { 9u32 }).to_be_bytes())
        .unwrap();
    attrs.push(kind, value).unwrap();
    nas(&mut attrs, v6);
    let start = client::request(
        ACCOUNTING_REQUEST,
        if v6 { 42 } else { 21 },
        attrs,
        SECRET,
        None,
        false,
    )
    .unwrap();
    exchange(host, accounting, start, ACCOUNTING_RESPONSE).await;
    let sessions = server.sessions().await;
    assert_eq!(sessions.as_array().unwrap().len(), 1);
    if v6 {
        assert_eq!(sessions[0]["nasIpv6Address"], host);
        assert_eq!(sessions[0]["framedIpv6Prefix"], PREFIX);
    } else {
        let mut attrs = session(sid);
        attrs.push(FILTER_ID, b"lab-filter").unwrap();
        let change = client::request(COA_REQUEST, 31, attrs, SECRET, None, true).unwrap();
        Packet::parse(&change)
            .unwrap()
            .verify(SECRET, true)
            .unwrap();
        exchange(host, dynamic, change, COA_ACK).await;
    }
    let stop = client::request(
        DISCONNECT_REQUEST,
        if v6 { 43 } else { 32 },
        session(sid),
        SECRET,
        None,
        false,
    )
    .unwrap();
    exchange(host, dynamic, stop, DISCONNECT_ACK).await;
    assert_eq!(server.sessions().await, json!([]));
}

#[tokio::test]
async fn radius_protocol() {
    let vector = hex::decode(concat!(
        "010000380f403f9473978057bd83d5cb98f4227a01066e656d6f0212",
        "0dbe708d93d413ce3196e43f782a0aee0406c0a80110050600000003"
    ))
    .unwrap();
    assert!(Packet::parse(&vector)
        .unwrap()
        .verify_pap(b"xyzzy5461", "arctangent"));
    timeout(Duration::from_secs(8),async{
        let server=Radius::new(true);
        let has_ipv6=UdpSocket::bind("[::1]:0").await.is_ok();
        let ports={
            let sockets=[0;3].map(|_|std::net::UdpSocket::bind("127.0.0.1:0").unwrap());
            sockets.each_ref().map(|s|s.local_addr().unwrap().port())
        };
        let config=json!({"authPort":ports[0],"accountingPort":ports[1],"coaPort":ports[2],
            "enableIpv6":has_ipv6,"sharedSecret":"radius-secret","rejectUnknownClients":true,
            "clients":[{"name":"loopback","ipAddress":"127.0.0.1","secret":"radius-secret"},{"name":"loopback-v6","ipAddress":"::1","secret":"radius-secret"}],
            "users":[{"username":"demo","password":"demo","enabled":true,"authType":"PAP","serviceType":2,"framedProtocol":1,
                       "framedIpAddress":"10.10.10.10","framedIpv6Prefix":PREFIX,"replyMessage":"ok"},
                      {"username":"chap","password":"chap","enabled":true,"authType":"CHAP","serviceType":2,"framedProtocol":1}]});
        server.start(config).await.unwrap();
        let status=server.snapshot().await;
        for (key,port) in ["authPort","accountingPort","coaPort"].into_iter().zip(ports){
            assert_eq!(status[key],port);
            if has_ipv6{assert_eq!(status[format!("{key}6")],port);}
        }
        exercise(&server,"127.0.0.1",ports).await;
        if has_ipv6{exercise(&server,"::1",ports).await;}
        server.stop().await.unwrap();
    }).await.unwrap();
}
