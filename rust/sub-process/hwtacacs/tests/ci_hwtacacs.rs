use md5::{Digest, Md5};
use netnexus_hwtacacs::{
    wire::{
        client, Accounting, Header, PacketType, HEADER_BYTES, VERSION_DEFAULT, VERSION_PAP_CHAP,
    },
    Hwtacacs,
};
use serde_json::{json, Value};
use std::{io::ErrorKind, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    time::timeout,
};

const HOST: &str = "127.0.0.1";
const SECRET: &str = "tacacs-secret";
const SINGLE: u8 = 4;
const PLAIN: u8 = 1;
const PAP: u8 = 2;
const CHAP: u8 = 3;

fn base() -> Value {
    json!({"port":0,"bindAddress":HOST,"enableIpv6":false,"sharedSecret":SECRET,
    "users":[{"username":"demo","password":"demo","privilegeLevel":15,"permitCommands":[".*"],"denyCommands":["^reboot$"]}]})
}
async fn connect(server: &Hwtacacs) -> TcpStream {
    let port = server.snapshot().await["port"].as_u64().unwrap() as u16;
    assert!(port > 0);
    TcpStream::connect((HOST, port)).await.unwrap()
}
fn start(user: &str) -> Vec<u8> {
    client::start_body(user, "vty0", HOST).unwrap()
}
fn auth(id: u32, seq: u8, body: Vec<u8>) -> Vec<u8> {
    client::packet(PacketType::Authentication, id, seq, body, SECRET.as_bytes())
}
fn typed(id: u32, user: &str, method: u8, data: &[u8], version: u8, flags: u8) -> Vec<u8> {
    let mut body = start(user);
    body[2] = method;
    body[7] = data.len() as u8;
    body.extend(data);
    let mut bytes = vec![version, 1, 1, flags];
    bytes.extend(id.to_be_bytes());
    bytes.extend((body.len() as u32).to_be_bytes());
    Header::parse(&bytes)
        .unwrap()
        .crypt(&mut body, SECRET.as_bytes());
    bytes.extend(body);
    bytes
}
fn pap(id: u32) -> Vec<u8> {
    typed(id, "demo", PAP, b"demo", VERSION_PAP_CHAP, SINGLE)
}
fn arguments(id: u32, args: &[&str], phase: Option<Accounting>) -> Vec<u8> {
    let kind = if phase.is_some() {
        PacketType::Accounting
    } else {
        PacketType::Authorization
    };
    let args = args.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    let body = client::arguments_body("demo", "vty0", HOST, &args, phase).unwrap();
    client::packet(kind, id, 1, body, SECRET.as_bytes())
}
async fn reply(stream: &mut TcpStream, packet: Vec<u8>) -> u8 {
    stream.write_all(&packet).await.unwrap();
    let mut bytes = [0; HEADER_BYTES];
    stream.read_exact(&mut bytes).await.unwrap();
    let header = Header::parse(&bytes).unwrap();
    assert_eq!(header.sequence, packet[2] + 1);
    assert_eq!(&bytes[4..8], &packet[4..8]);
    assert_eq!(bytes[1], packet[1]);
    let mut body = vec![0; header.length];
    stream.read_exact(&mut body).await.unwrap();
    header.crypt(&mut body, SECRET.as_bytes());
    if matches!(header.kind, PacketType::Accounting) {
        body[4]
    } else {
        body[0]
    }
}
async fn rejected(mut peer: TcpStream, packet: Vec<u8>) {
    let _ = peer.write_all(&packet).await;
    match peer.read(&mut [0; 1]).await {
        Ok(0) => {}
        Err(e)
            if matches!(
                e.kind(),
                ErrorKind::ConnectionReset | ErrorKind::ConnectionAborted
            ) => {}
        other => panic!("expected connection close without any reply, got {other:?}"),
    }
}
async fn conversations(server: &Hwtacacs) {
    let mut peer = connect(server).await;
    let password = || client::password_body("demo").unwrap();
    assert_eq!(reply(&mut peer, auth(1001, 1, start("demo"))).await, 5);
    assert_eq!(reply(&mut peer, auth(1001, 3, password())).await, 1);
    for (id, user, pass, version, status) in [
        (1101, "demo", "demo", VERSION_PAP_CHAP, 1),
        (1102, "demo", "wrong-password", VERSION_PAP_CHAP, 2),
        (1103, "", "demo", VERSION_PAP_CHAP, 2),
        (1104, "demo", "demo", VERSION_DEFAULT, 7),
    ] {
        assert_eq!(
            reply(
                &mut peer,
                typed(id, user, PAP, pass.as_bytes(), version, SINGLE)
            )
            .await,
            status
        );
    }
    let mut change = start("demo");
    change[0] = 2;
    assert_eq!(reply(&mut peer, auth(1105, 1, change)).await, 2);
    let challenge = [0x10, 0x20, 0x30, 0x40, 0x50, 0x60, 0x70, 0x80];
    let mut data = vec![7];
    data.extend(challenge);
    data.extend(
        Md5::new()
            .chain_update([7])
            .chain_update(b"demo")
            .chain_update(challenge)
            .finalize(),
    );
    assert_eq!(
        reply(
            &mut peer,
            typed(1106, "demo", CHAP, &data, VERSION_PAP_CHAP, SINGLE)
        )
        .await,
        1
    );
    for (seq, body, status) in [(1, start(""), 4), (3, password(), 5), (5, password(), 1)] {
        assert_eq!(reply(&mut peer, auth(1107, seq, body)).await, status);
    }
    let allow = [
        "service=shell",
        "cmd=display",
        "cmd-arg=version",
        "cmd-arg=<cr>",
    ];
    let deny = ["service=shell", "cmd=reboot", "cmd-arg=<cr>"];
    assert_eq!(reply(&mut peer, arguments(2001, &allow, None)).await, 1);
    assert_eq!(reply(&mut peer, arguments(2002, &deny, None)).await, 16);
    let args = ["service=shell", "task_id=42"];
    assert_eq!(
        reply(&mut peer, arguments(3001, &args, Some(Accounting::Start))).await,
        1
    );
    let sessions = server.sessions().await;
    assert_eq!(sessions.as_array().unwrap().len(), 1);
    assert_eq!(sessions[0]["taskId"], "42");
    assert_eq!(
        reply(&mut peer, arguments(3002, &args, Some(Accounting::Stop))).await,
        1
    );
    assert_eq!(server.sessions().await, json!([]));
    let history = server.requests().await;
    assert!(history.as_array().unwrap().len() >= 6);
    assert!(!history.to_string().contains("wrong-password"));
    assert!(!history.to_string().contains(SECRET));
    for sequence in [5, 255] {
        let mut invalid = connect(server).await;
        let id = 1200 + u32::from(sequence);
        assert_eq!(reply(&mut invalid, auth(id, 1, start("demo"))).await, 5);
        rejected(invalid, auth(id, sequence, password())).await;
    }
    let mut invalid =
        client::arguments_body("demo", "vty0", HOST, &[], Some(Accounting::Start)).unwrap();
    invalid[0] = 6;
    assert_eq!(
        reply(
            &mut peer,
            client::packet(PacketType::Accounting, 1300, 1, invalid, SECRET.as_bytes())
        )
        .await,
        2
    );
}

#[tokio::test]
async fn hwtacacs_protocol() {
    timeout(Duration::from_secs(12),async{
        let fixed=auth(0x01020304,1,start("demo"));
        let encoded=fixed[HEADER_BYTES..].iter().map(|b|format!("{b:02x}")).collect::<String>();
        assert_eq!(encoded,"402e5bf6cbe0611e1a803d24e32287722685cd0db1a9592450");
        let server=Hwtacacs::new(true);
        let mut config=base();
        config["clients"]=json!([{"name":"test","ipAddress":HOST,"secret":SECRET}]);
        server.start(config).await.unwrap();
        conversations(&server).await;
        server.stop().await.unwrap();
        for users in [json!([]),json!([{"username":"demo","password":"demo","enabled":false}]),Value::Null]{
            let mut config=base();
            if users.is_null(){config.as_object_mut().unwrap().remove("users");}else{config["users"]=users;}
            server.start(config).await.unwrap();
            assert_eq!(reply(&mut connect(&server).await,pap(1400)).await,2);
            server.stop().await.unwrap();
        }
        for (extra,flags,allowed) in [
            (json!({"sharedSecret":"different-global-secret","clients":[{"ipAddress":HOST,"secret":SECRET}]}),SINGLE,true),
            (json!({"clients":[{"ipAddress":HOST}]}),SINGLE,true),
            (json!({"rejectUnknownClients":true,"clients":[]}),SINGLE,false),
            (json!({}),SINGLE|PLAIN,false),
            (json!({"allowUnencrypted":true}),SINGLE|PLAIN,true)
        ]{
            let mut config=base();
            config.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            server.start(config).await.unwrap();
            let packet=typed(1500,"demo",PAP,b"demo",VERSION_PAP_CHAP,flags);
            let mut peer=connect(&server).await;
            if allowed{assert_eq!(reply(&mut peer,packet).await,1);}else{rejected(peer,packet).await;}
            server.stop().await.unwrap();
        }
        server.start(base()).await.unwrap();
        rejected(connect(&server).await,[auth(1600,1,vec![]),pap(1601)].concat()).await;
        let history=server.requests().await;
        let records=history.as_array().unwrap();
        assert!(records.iter().any(|r|r["sessionId"]==1600 && r["status"]=="error"));
        assert!(!records.iter().any(|r|r["sessionId"]==1601));
        server.stop().await.unwrap();
        let mut config=base();
        config["idleTimeoutMs"]=json!(-1);
        assert!(server.start(config).await.is_err());
    }).await.unwrap();
}

#[tokio::test]
async fn hwtacacs_app_lifecycle() {
    timeout(Duration::from_secs(5), async {
        let server = Hwtacacs::new(true);
        let mut events = server.subscribe();
        let mut config = base();
        config["maxHistory"] = json!(12);
        let blocked = TcpListener::bind((HOST, 0)).await.unwrap();
        config["port"] = json!(blocked.local_addr().unwrap().port());
        assert!(server.start(config.clone()).await.is_err());
        assert_eq!(server.snapshot().await["running"], false);
        drop(blocked);
        let (first, second) =
            tokio::join!(server.start(config.clone()), server.start(config.clone()));
        assert_ne!(first.is_ok(), second.is_ok());
        let mut peer = connect(&server).await;
        for id in 1..=3 {
            assert_eq!(reply(&mut peer, pap(id)).await, 1);
        }
        let status = server.snapshot().await;
        assert_eq!(status["status"], "running");
        assert_eq!(status["requestCount"], 3);
        server.stop().await.unwrap();
        assert!(server.stop().await.is_err());
        assert_eq!(peer.read(&mut [0; 1]).await.unwrap(), 0);
        let mut seen_running = false;
        let mut seen_stopped = false;
        while let Ok(event) = events.try_recv() {
            assert!(!event.to_string().contains(SECRET));
            seen_running |= event["data"]["status"] == "running";
            seen_stopped |= event["data"]["status"] == "stopped";
        }
        assert!(seen_running && seen_stopped);
        server.start(config).await.unwrap();
        assert_eq!(server.snapshot().await["requestCount"], 0);
        assert_eq!(server.sessions().await, json!([]));
        server.stop().await.unwrap();
    })
    .await
    .unwrap();
}
