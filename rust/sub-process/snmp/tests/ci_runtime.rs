use async_snmp::{
    message::CommunityMessage, DecodeConfig, GenericTrap, NotificationPdu, Oid, PduType,
    ResponsePdu, TrapV1Notification, Value as Smi, VarBind, Version,
};
use netnexus_snmp::Snmp;
use serde_json::{json, Value};
use std::time::Duration;
use tokio::{
    net::UdpSocket,
    time::{sleep, timeout},
};
const DEMO: &str = include_str!("../../../../scripts/manual/snmp/mibs/NETNEXUS-DEMO-MIB.mib");
const NAME: &str = "1.3.6.1.4.1.55555.1.1.1.0";
const WRITABLE: &str = "1.3.6.1.4.1.55555.1.1.3.0";
const NAMES: &str = "1.3.6.1.4.1.55555.1.2.1.1.2";
const STATUS: &str = "1.3.6.1.4.1.55555.1.2.1.1.3";
const TRAP: &str = "1.3.6.1.4.1.55555.0.1";
const TRAP_MIB: &str = r#"TEST-TRAPS-MIB DEFINITIONS ::= BEGIN
IMPORTS NOTIFICATION-TYPE FROM SNMPv2-SMI netNexusDemoMIB FROM NETNEXUS-DEMO-MIB;
demoTrapNotifications OBJECT IDENTIFIER ::= { netNexusDemoMIB 0 }
demoEnterpriseTrap NOTIFICATION-TYPE
    STATUS current
    DESCRIPTION "An enterprise-specific trap."
    ::= { demoTrapNotifications 1 }
END
"#;

fn text(value: &str) -> Smi {
    Smi::OctetString(value.as_bytes().to_vec().into())
}
fn row(oid: &str, value: Smi) -> VarBind {
    VarBind::new(oid.parse::<Oid>().unwrap(), value)
}

// The peer is deliberately independent of the manager and its MIB workspace.
async fn agent(socket: UdpSocket) {
    let mut rows = [
        row(NAME, text("NetNexus Utility Agent")),
        row(WRITABLE, text("before-set")),
        row(&format!("{NAMES}.1"), text("loopback0")),
        row(&format!("{NAMES}.2"), text("ethernet0")),
        row(&format!("{STATUS}.1"), Smi::Integer(1)),
        row(&format!("{STATUS}.2"), Smi::Integer(2)),
        row("1.3.6.1.4.1.55555.2.0", Smi::Integer(0)),
    ];
    let mut buf = vec![0; 4096];
    loop {
        let (n, from) = socket.recv_from(&mut buf).await.unwrap();
        let msg = CommunityMessage::decode(buf[..n].to_vec().into(), DecodeConfig::STRICT)
            .unwrap()
            .value;
        let pdu = msg.pdu().standard().unwrap();
        let query = &pdu.varbinds()[0];
        let responses = match pdu.pdu_type() {
            PduType::GetRequest => vec![rows.iter().find(|v| v.oid == query.oid).unwrap().clone()],
            PduType::SetRequest => {
                assert_eq!(query.oid.to_string(), WRITABLE);
                rows[1] = query.clone();
                vec![query.clone()]
            }
            PduType::GetNextRequest | PduType::GetBulkRequest => {
                let count = if pdu.pdu_type() == PduType::GetNextRequest {
                    1
                } else {
                    5
                };
                rows.iter()
                    .filter(|v| v.oid > query.oid)
                    .take(count)
                    .cloned()
                    .collect()
            }
            other => panic!("unexpected query {other:?}"),
        };
        let response = ResponsePdu::success(Version::V2c, pdu.request_id(), responses).unwrap();
        let bytes = CommunityMessage::v2c("public", response)
            .unwrap()
            .encode()
            .unwrap();
        socket.send_to(&bytes, from).await.unwrap();
    }
}

async fn query(service: &Snmp, op: &str, input: Value) -> Value {
    service
        .operation(op, input)
        .await
        .unwrap_or_else(|e| panic!("{op}: {e}"))
}

async fn queries(service: &Snmp) {
    for (method, oid) in [
        ("sendGetRequest", NAME),
        ("sendGetNextRequest", NAME.trim_end_matches(".0")),
    ] {
        let row = query(service, method, json!({"oid":oid})).await["varbinds"][0].take();
        assert_eq!(row["value"], "NetNexus Utility Agent");
        assert_eq!(row["oid"], NAME);
        assert_eq!(row["oidName"], "NETNEXUS-DEMO-MIB::demoAgentName");
        assert_eq!(row["oidInstance"], "0");
        assert_eq!(row["oidMatched"], true);
    }
    let write = query(
        service,
        "sendSetRequest",
        json!({"oid":WRITABLE,"value":"after-set","type":"OctetString"}),
    )
    .await;
    assert_eq!(write["varbinds"][0]["value"], "after-set");
    let read = query(service, "sendGetRequest", json!({"oid":WRITABLE})).await;
    assert_eq!(read["varbinds"][0]["value"], "after-set");
    for (method, oid, name, field, expected) in [
        (
            "sendWalkRequest",
            NAMES,
            "demoIfName",
            "value",
            json!(["loopback0", "ethernet0"]),
        ),
        (
            "sendWalkRequest",
            STATUS,
            "demoIfStatus",
            "value",
            json!([1, 2]),
        ),
        (
            "listOidInstances",
            NAMES,
            "demoIfName",
            "instance",
            json!(["1", "2"]),
        ),
    ] {
        let result = query(
            service,
            method,
            json!({"oid":oid,"limit":10,"maxRepetitions":5}),
        )
        .await;
        let rows = result["rows"].as_array().unwrap();
        assert_eq!(rows.len(), 2);
        for (i, item) in rows.iter().enumerate() {
            assert_eq!(item[field], expected[i]);
            assert_eq!(item["oidName"], format!("NETNEXUS-DEMO-MIB::{name}"));
            assert_eq!(item["oidInstance"], (i + 1).to_string());
            assert_eq!(item["oidMatched"], true);
            if oid == STATUS {
                assert_eq!(item["displayValue"], ["up (1)", "down (2)"][i]);
            }
        }
    }
}

async fn receive(
    service: &Snmp,
    socket: &UdpSocket,
    packet: CommunityMessage,
    total: usize,
) -> Value {
    socket.send(&packet.encode().unwrap()).await.unwrap();
    timeout(Duration::from_secs(3), async {
        loop {
            let page = query(service, "getTrapList", json!({"page":1,"pageSize":20})).await;
            if page["total"] == total {
                assert_eq!(page["totalTraps"], total);
                assert_eq!(page["historyCount"], total);
                return page["list"][0].clone();
            }
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap()
}

async fn traps(service: &Snmp, port: u16) {
    let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    socket.connect(("127.0.0.1", port)).await.unwrap();
    let notification = NotificationPdu::trap_v2(
        Version::V2c,
        31,
        123,
        &TRAP.parse().unwrap(),
        vec![row(NAME, text("utility-trap"))],
    )
    .unwrap();
    let event = receive(
        service,
        &socket,
        CommunityMessage::v2c("public", notification).unwrap(),
        1,
    )
    .await;
    assert_eq!(event["version"], "v2c");
    assert_ne!(event["community"], "public");
    assert_eq!(event["trapOid"], TRAP);
    assert_eq!(event["trapName"], "TEST-TRAPS-MIB::demoEnterpriseTrap");
    assert!(event["varbinds"]
        .as_array()
        .unwrap()
        .iter()
        .any(|v| v["oid"] == NAME && v["value"] == "utility-trap"));
    let mut cases = vec![
        ("1.3.6.1.4.1.55555", 6, 1, TRAP.to_string()),
        (
            "1.3.6.1.4.1.55555.0",
            6,
            2,
            "1.3.6.1.4.1.55555.0.0.2".into(),
        ),
    ];
    for n in 0..6 {
        cases.push(("1.3.6.1.4.1", n, 0, format!("1.3.6.1.6.3.1.1.5.{}", n + 1)));
    }
    for (i, (enterprise, generic, specific, oid)) in cases.into_iter().enumerate() {
        let trap = TrapV1Notification::new(
            enterprise.parse().unwrap(),
            [127, 0, 0, 1],
            GenericTrap::from_i32(generic),
            specific,
            123,
            vec![],
        )
        .unwrap();
        let event = receive(
            service,
            &socket,
            CommunityMessage::v1_trap("public", trap).unwrap(),
            i + 2,
        )
        .await;
        assert_eq!(event["version"], "v1");
        assert_eq!(event["enterpriseOid"], enterprise);
        assert_eq!(event["genericType"], generic);
        assert_eq!(event["trapOid"], oid);
        if oid == TRAP {
            assert_eq!(event["trapName"], "TEST-TRAPS-MIB::demoEnterpriseTrap");
        }
    }
}

async fn stopped(service: &Snmp) {
    assert_eq!(service.snapshot().await["running"], false);
    for op in [
        "sendGetRequest",
        "sendGetNextRequest",
        "sendSetRequest",
        "sendWalkRequest",
        "listOidInstances",
        "startTrap",
        "getTrapList",
        "getMibStatus",
        "getMibSource",
        "compileMibs",
        "translateOid",
    ] {
        assert!(service
            .operation(op, json!({}))
            .await
            .unwrap_err()
            .contains("未启动"));
    }
    assert_eq!(service.snapshot().await["trapRunning"], false);
}

#[tokio::test]
async fn snmp_process_runtime() {
    timeout(Duration::from_secs(15),async{
        let tmp=tempfile::tempdir().unwrap();
        let service=Snmp::new(true,tmp.path().to_owned());
        let socket=UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let port=UdpSocket::bind("127.0.0.1:0").await.unwrap().local_addr().unwrap().port();
        let config=json!({"targetHost":"127.0.0.1","queryPort":socket.local_addr().unwrap().port(),"port":port,"supportedVersions":["v1","v2c"],"community":"public","timeout":2000,"retries":0});
        let agent=tokio::spawn(agent(socket));
        stopped(&service).await;
        service.start(config.clone()).await.unwrap();
        assert_eq!(service.snapshot().await["running"],true);
        assert_eq!(service.snapshot().await["trapRunning"],false);
        let summary=query(&service,"compileMibs",json!({"files":[{"path":"NETNEXUS-DEMO-MIB.mib","source":DEMO},{"path":"TEST-TRAPS-MIB.mib","source":TRAP_MIB}]})).await;
        assert_eq!(summary["failedFiles"],json!([]));
        assert_eq!(query(&service,"translateOid",json!({"oid":NAME})).await["moduleQualifiedName"],"NETNEXUS-DEMO-MIB::demoAgentName");
        assert_eq!(query(&service,"getMibSource",json!({"filePath":"NETNEXUS-DEMO-MIB.mib"})).await["source"],DEMO);
        queries(&service).await;
        let empty=query(&service,"getTrapList",json!({})).await;
        assert_eq!(empty["total"],0);
        assert_eq!(empty["list"],json!([]));
        assert_eq!(query(&service,"startTrap",json!({})).await["trapRunning"],true);
        traps(&service,port).await;
        assert_eq!(query(&service,"stopTrap",json!({})).await["trapRunning"],false);
        assert_eq!(query(&service,"sendGetRequest",json!({"oid":NAME})).await["varbinds"][0]["value"],"NetNexus Utility Agent");
        service.stop().await.unwrap();
        stopped(&service).await;
        service.start(config).await.unwrap();
        assert_eq!(service.snapshot().await["running"],true);
        assert_eq!(service.snapshot().await["trapRunning"],false);
        service.stop().await.unwrap();
        agent.abort();
        assert!(agent.await.unwrap_err().is_cancelled());
    }).await.unwrap();
}
