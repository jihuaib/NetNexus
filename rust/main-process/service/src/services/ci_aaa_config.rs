use super::{Document, Protocol, Store};
use serde_json::{json, Value};

#[test]
fn hwtacacs_config() {
    let root = tempfile::tempdir().unwrap();
    let protocol = Protocol::Hwtacacs;
    let store = Store::open(root.path().to_owned()).unwrap();
    let mut doc = Document::load(&store, protocol).unwrap();
    assert_eq!(doc.public()["hasCredentials"], false);
    let credentials = json!({
        "sharedSecret":"legacy-file-secret","rejectUnknownClients":true,"port":49001,"maxHistory":77,
        "clients":[{"name":"nas","ipAddress":"192.0.2.1","secret":"specific-client-secret"}],
        "users":[{"username":"operator","password":"file-user-password","enabled":true}],
        "bindAddress":"127.0.0.1","bindAddress6":"::1","enableIpv6":false
    });
    doc.update(protocol, credentials.clone()).unwrap();
    doc.save(&store, protocol).unwrap();
    let file = root.path().join("hwtacacs.enc");
    let bytes = std::fs::read(&file).unwrap();
    for secret in [
        "file-user-password",
        "specific-client-secret",
        "legacy-file-secret",
    ] {
        assert!(!String::from_utf8_lossy(&bytes).contains(secret));
    }
    let mut doc = Document::at_revision(&store, protocol, 1).unwrap();
    assert_eq!(doc.launch().unwrap(), credentials);
    assert_eq!(std::fs::read(&file).unwrap(), bytes);
    let ui = json!({"sharedSecret":"edited-ui-secret","rejectUnknownClients":false,"port":49,"maxHistory":12});
    doc.update(protocol, ui.clone()).unwrap();
    let merged = doc.launch().unwrap();
    for key in ["sharedSecret", "rejectUnknownClients", "port", "maxHistory"] {
        assert_eq!(merged[key], ui[key]);
    }
    for key in ["users", "clients"] {
        assert_eq!(merged[key], credentials[key]);
    }
    doc.save(&store, protocol).unwrap();
    assert!(Document::at_revision(&store, protocol, 1).is_err());
    let mut doc = Document::at_revision(&store, protocol, 2).unwrap();
    assert_eq!(
        doc.public(),
        json!({"config":{"rejectUnknownClients":false,"port":49,"maxHistory":12},"revision":2,"hasCredentials":true})
    );
    assert_eq!(doc.launch().unwrap(), merged);
    doc.update(
        protocol,
        json!({"port":49,"users":[],"clients":[],"enableIpv6":false}),
    )
    .unwrap();
    doc.save(&store, protocol).unwrap();
    let restored = Document::load(&store, protocol).unwrap().launch().unwrap();
    assert_eq!(restored["users"], json!([]));
    assert_eq!(restored["clients"], json!([]));
    assert_eq!(restored["enableIpv6"], false);
    for invalid in [
        Value::Null,
        json!([]),
        json!({"users":{}}),
        json!({"clients":"bad"}),
    ] {
        assert!(Document::load(&store, protocol)
            .unwrap()
            .update(protocol, invalid)
            .is_err());
    }
    std::fs::write(&file, b"invalid").unwrap();
    assert!(Document::load(&store, protocol).is_err());
}
