use super::*;

// Evaluated independently with shared/bgpNlriSequence.js buildNlriSequence().at(i).
#[test]
fn seeded_add_path_matches_saved_preview() -> Result<()> {
    let mut c = json!({"addressFamily":1,"prefix":"203.0.113.1","mask":32,"count":4,"nlriSeed":42,
        "nlriRules":[{"type":"addPath","mode":"random","min":10,"max":100000,"cycle":2}]});
    let ids = |config: &Value| -> Result<Vec<u32>> {
        Ok(rows(1, config)?
            .iter()
            .map(|r| r.nlri.path_id.unwrap())
            .collect())
    };
    for _ in 0..2 {
        assert_eq!(ids(&c)?, [58824, 59580, 58824, 59580]);
    }
    c["nlriRules"][0]["repeat"] = json!(2);
    assert_eq!(ids(&c)?, [58824, 58824, 59580, 59580]);
    c["nlriRules"][0]["max"] = json!(9);
    assert!(rows(1, &c).is_err());
    Ok(())
}

#[test]
fn mvpn_sequence_advances_the_selected_field_only() -> Result<()> {
    let mut c =
        json!({"addressFamily":6,"routeType":2,"rd":"100:1","sourceAs":"65535","count":"2"});
    let ad = rows(6, &c)?;
    assert_eq!(ad[0].overrides["sourceAs"], 65535);
    assert_eq!(ad[1].overrides["sourceAs"], 65536);
    assert_ne!(ad[0].nlri.raw, ad[1].nlri.raw);
    c["sourceAs"] = json!(u32::MAX);
    assert!(rows(6, &c).is_err());
    for kind in [3, 5, 6, 7] {
        let input = json!({"routeType":kind,"rd":"100:1","sourceAs":65535,"sourceIp":"192.0.2.2",
            "groupIp":"239.1.0.1","originatingRouterIp":"192.0.2.9","count":2});
        let r = rows(6, &input)?;
        assert_eq!(r[1].overrides["groupIp"], "239.1.0.2");
        assert_eq!(r[1].overrides["sourceIp"], "192.0.2.2");
        if kind == 3 {
            assert_eq!(r[1].overrides["originatingRouterIp"], "192.0.2.9");
        }
        if kind >= 6 {
            assert_eq!(r[1].overrides["sourceAs"], 65535);
        }
    }
    Ok(())
}

#[test]
fn protocol_validation_rules() -> Result<()> {
    let mut c = speaker(u32::MAX, &[1]);
    for port in ["1", "179", "65535"] {
        c["port"] = json!(port);
        let cfg = Config::parse(&c)?;
        assert_eq!(cfg.port.to_string(), port);
    }
    c["port"] = json!("65536");
    assert!(Config::parse(&c).is_err());
    c["port"] = json!("179");
    c["localAs"] = json!("4294967296");
    assert!(Config::parse(&c).is_err());
    let mut label = json!({"prefix":"192.0.2.1","mask":32,"count":1,"labelMode":"increment","labelStart":1048575});
    assert_eq!(one(12, &label)?.nlri.labels, vec![1048575]);
    label["count"] = json!(2);
    assert!(rows(12, &label).is_err());
    label["labelStart"] = json!(1048576);
    assert!(rows(12, &label).is_err());
    Ok(())
}
