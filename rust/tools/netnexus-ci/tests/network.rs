//! Only invalid network configuration requests go through the management API.
//! No test changes an interface, listener key or route on the developer's host.
use netnexus_network_tools as network;
use netnexus_storage::Secrets;
use netnexus_tcp_auth::{validate, validate_schedule};
use serde_json::{json, Value};
use std::{
    fs,
    time::{SystemTime, UNIX_EPOCH},
};

// The native service intentionally rejects simultaneous mutation attempts.
static NETWORK_WRITE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn persisted(ao: bool, profiles: &Value) {
    let dir = tempfile::tempdir().unwrap();
    let other = tempfile::tempdir().unwrap();
    let secrets = Secrets::new(dir.path());
    assert_eq!(secrets.load(ao).unwrap(), json!([]));
    secrets.save(ao, profiles).unwrap();
    let reopened = Secrets::new(dir.path());
    assert_eq!(reopened.load(ao).unwrap(), *profiles);
    assert_eq!(reopened.load(!ao).unwrap(), json!([]));
    assert_eq!(Secrets::new(other.path()).load(ao).unwrap(), json!([]));
    let path = dir
        .path()
        .join(if ao { "tcp-ao.enc" } else { "tcp-md5.enc" });
    let stored = fs::read(&path).unwrap();
    assert!(!String::from_utf8_lossy(&stored).contains("fixture-private"));
    // A truncated settings file must not be silently treated as a fresh profile list.
    fs::write(&path, &stored[..3]).unwrap();
    assert!(reopened.load(ao).is_err());
    assert_eq!(fs::read(path).unwrap(), &stored[..3]);
}

#[test]
fn tcp_md5_settings() {
    let profile = |peer: &str| json!({"peer":peer,"key":"fixture-private"});
    let config = |p: Value| json!({"authType":"tcp-md5","profiles":p});
    let good = config(json!([profile("192.0.2.0/24"), profile("2001:db8::/64")]));
    validate(&good).unwrap();
    persisted(false, &good["profiles"]);
    for peer in [
        "::ffff:192.0.2.1",
        "192.0.2.1/24",
        "192.0.2.0/33",
        "::/129",
        "no-host",
        "2001:db8::1/64",
        "192.0.2.0/-1",
    ] {
        assert!(validate(&config(json!([profile(peer)]))).is_err(), "{peer}");
    }
    for peer in ["192.0.2.1", "192.0.2.0/24", "192.0.0.0/16"] {
        let mut values = good.clone();
        values["profiles"]
            .as_array_mut()
            .unwrap()
            .push(profile(peer));
        assert!(validate(&values).is_err());
    }
    for (key, ok) in [
        ("x".repeat(80), true),
        ("x".repeat(81), false),
        ("中".repeat(27), false),
        ("a\0b".into(), false),
        (String::new(), false),
    ] {
        let mut values = good.clone();
        values["profiles"][0]["key"] = json!(key);
        assert_eq!(validate(&values).is_ok(), ok);
    }
    let mut profiles: Vec<Value> = (1..=32).map(|n| profile(&format!("192.0.2.{n}"))).collect();
    validate(&config(json!(profiles))).unwrap();
    profiles.push(profile("192.0.2.33"));
    assert!(validate(&config(json!(profiles))).is_err());
}

#[test]
fn tcp_ao_settings() {
    let boundary = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
        + 3600;
    let first = json!({"id":"a","key":"fixture-private","algorithm":"hmac(sha1)","macLength":12,"sndId":0,"rcvId":1,"sendEnd":boundary,"acceptEnd":boundary+60});
    let second = json!({"id":"b","key":"fixture-private2","algorithm":"hmac(sha256)","macLength":16,"sndId":255,"rcvId":254,"sendStart":boundary,"acceptStart":boundary-60});
    let good =
        json!({"authType":"tcp-ao","profiles":[{"peer":"2001:db8::/64","keys":[first,second]}]});
    validate(&good).unwrap();
    validate_schedule(&good["profiles"][0]).unwrap();
    persisted(true, &good["profiles"]);
    for (field, value) in [
        ("id", json!("a")),
        ("sndId", json!(0)),
        ("rcvId", json!(1)),
        ("sndId", json!(256)),
        ("rcvId", json!(-1)),
        ("algorithm", json!("unknown")),
        ("macLength", json!(33)),
        ("sendStart", json!(boundary - 1)),
        ("acceptStart", json!(boundary + 1)),
        ("sendEnd", json!(boundary)),
        ("key", json!("")),
    ] {
        let mut input = good.clone();
        input["profiles"][0]["keys"][1][field] = value;
        assert!(validate(&input).is_err(), "accepted invalid {field}");
    }
    let mut gap = good["profiles"][0].clone();
    gap["keys"][1]["sendStart"] = json!(boundary + 1);
    assert!(validate_schedule(&gap).is_err());
    let mut static_key = json!({"authType":"tcp-ao","profiles":[{"peer":"192.0.2.1","keys":[{"key":"too-short","algorithm":"cmac(aes)"}]}]});
    assert!(validate(&static_key).is_err());
    static_key["profiles"][0]["keys"][0]["key"] = json!("1234567890abcdef");
    validate(&static_key).unwrap();
}

#[tokio::test]
async fn vlan_interfaces() {
    let _guard = NETWORK_WRITE.lock().await;
    let base = json!({"parent":"netnexus-no-such-test-parent","vlanId":100,"ipv4":"192.0.2.1/24","ipv6":"2001:db8::1/64"});
    for (field, error, values) in [
        ("vlanId", "VLAN", json!([0, -1, 4095, "10", 1.1, null])),
        ("parent", "父接口", json!(["", "en3\nexit", null])),
        (
            "ipv4",
            "IPv4",
            json!([
                "192.0.2.1/0",
                "192.0.2.1/33",
                "256.0.0.1/24",
                "192.0.2.1/24\nup",
                "::1/32",
                1
            ]),
        ),
        (
            "ipv6",
            "IPv6",
            json!([
                "fe80::1%en4/64",
                "2001:db8::1/129",
                "::2",
                "::1/64/64",
                "192.0.2.1/24"
            ]),
        ),
    ] {
        for value in values.as_array().unwrap() {
            let mut request = base.clone();
            request[field] = value.clone();
            let err = network::create_vlan_interface(request).await.unwrap_err();
            assert!(err.contains(error), "{field}={value} {err}");
        }
    }
}

#[tokio::test]
async fn native_routes() {
    let _guard = NETWORK_WRITE.lock().await;
    let base = json!({"action":"add","family":"IPv4","destinationPrefix":"192.0.2.0/24","gateway":"192.0.2.1","metric":25});
    for (field, value, message) in [
        ("family", json!("other"), "IPv4"),
        ("action", json!("change"), "路由操作"),
        ("gateway", json!(""), "下一跳"),
        ("gateway", json!("::1"), "地址族"),
        ("destinationPrefix", json!("2001:db8::/64"), "地址族"),
        ("destinationPrefix", json!("192.0.2.1"), "CIDR"),
        ("interfaceName", json!("-invalid"), "接口名称"),
        ("metric", json!(1000000), "Metric"),
        ("metric", json!("-1"), "Metric"),
    ] {
        let mut request = base.clone();
        request[field] = value;
        let err = network::manage_route(request).await.unwrap_err();
        assert!(err.contains(message), "{field}: {err}");
    }
}
