use super::*;
use rusqlite::Connection;

async fn database(test: impl FnOnce(&mut Connection) -> Result<()> + Send + 'static) -> Result<()> {
    Rib::open(Path::new(":memory:"))?.run(test).await
}
fn put(db: &mut Connection, f: u8, c: &Value) -> Result<Value> {
    rib::mutate(db, f, c, route::generate(f, c)?, false)
}
fn page(db: &Connection, f: u8, opts: Value) -> Result<Value> {
    rib::page(db, f, &[json!(f), json!(1), json!(100), opts])
}
fn scalar(db: &Connection, sql: &str) -> Result<i64> {
    Ok(db.query_row(sql, [], |r| r.get(0))?)
}

#[tokio::test]
async fn bgp_route_group_store() -> Result<()> {
    database(|db|{
        let c=json!({"prefix":"10.0.0.1","mask":24,"rd":"65000:1","count":3,"groupId":"a","groupName":"Name a","label":100});
        assert_eq!(put(db,4,&c)?,json!({"added":3,"deleted":0,"updated":0,"unchanged":0,"total":3}));
        let groups=rib::groups(db)?;
        assert_eq!(groups["groups"][0]["routeCount"],3);
        assert_eq!(groups["groups"][0]["groupName"],"Name a");
        assert!(groups["groups"][0]["generatedAt"].as_i64().unwrap()>0);
        let before=page(db,4,json!({"groupId":"a"}))?;
        let row=&before["list"][0];
        assert_eq!(row["ip"],"10.0.0.0");
        assert_eq!(row["rd"],"65000:1");
        assert_eq!(row["pathId"],0);
        for invalid in [json!({"groupId":"b","routes":[{"prefix":"10.8.0.0/24"},{"prefix":"10.0.0.199/24"}],"rd":"65000:1"}),
                        json!({"groupId":"a","routes":[{"prefix":"10.1.0.0/24"},{"prefix":"10.1.0.7/24"}]}),
                        json!({"groupId":"a","routes":[{"prefix":"10.1.0.0/24"},{"prefix":"bad-address"}]})]{
            assert!(put(db,4,&invalid).is_err());
            assert_eq!(rib::groups(db)?,groups);
            assert_eq!(page(db,4,json!({}))?,before);
        }
        assert!(put(db,1,&c).is_err());
        assert_eq!(rib::delete_one(db,4,&json!({"routeKey":row["routeKey"],"groupId":"b"}))?["deleted"],0);
        assert_eq!(rib::delete_one(db,4,row)?["deleted"],1);
        assert_eq!(rib::groups(db)?["groups"][0]["routeCount"],2);
        assert_eq!(rib::withdraw(db,&c)?["deleted"],2);
        assert_eq!(rib::withdraw(db,&c)?["deleted"],0);
        assert_eq!(scalar(db,"SELECT COUNT(*) FROM attributes")?,0);
        Ok(())
    }).await
}

#[tokio::test]
async fn bgp_route_group_bulk_replace() -> Result<()> {
    database(|db|{
        let mut c=json!({"groupId":"bulk","prefix":"192.0.2.1","mask":32,"count":6,"med":10});
        assert_eq!(put(db,1,&c)?["added"],6);
        db.execute_batch("CREATE TABLE audit(action TEXT);
            CREATE TRIGGER changes AFTER UPDATE ON routes_1 BEGIN INSERT INTO audit VALUES('update'); END;
            CREATE TRIGGER additions AFTER INSERT ON routes_1 BEGIN INSERT INTO audit VALUES('insert'); END;
            CREATE TRIGGER removals AFTER DELETE ON routes_1 BEGIN INSERT INTO audit VALUES('delete'); END;")?;
        let before=page(db,1,json!({}))?;
        assert_eq!(put(db,1,&c)?,json!({"added":0,"updated":0,"deleted":0,"unchanged":6,"total":6}));
        assert_eq!(scalar(db,"SELECT COUNT(*) FROM audit")?,0);
        assert_eq!(page(db,1,json!({}))?,before);
        c["prefix"]=json!("192.0.2.3");
        c["med"]=json!(20);
        assert_eq!(put(db,1,&c)?,json!({"added":2,"updated":4,"deleted":2,"unchanged":0,"total":6}));
        for (action,n) in [("update",4),("delete",2),("insert",2)]{
            assert_eq!(scalar(db,&format!("SELECT COUNT(*) FROM audit WHERE action='{action}'"))?,n);
        }
        assert_eq!(scalar(db,"SELECT COUNT(*) FROM routes_1 WHERE seq BETWEEN 3 AND 6")?,4);
        assert_eq!(scalar(db,"SELECT COUNT(*) FROM attributes")?,1);
        assert_eq!(scalar(db,"SELECT refs FROM attributes")?,6);
        let stable=page(db,1,json!({}))?;
        db.execute_batch("CREATE TRIGGER abort_update AFTER UPDATE ON routes_1 WHEN OLD.seq=5 BEGIN SELECT RAISE(ABORT,'injected update failure'); END;")?;
        c["med"]=json!(30);
        assert!(put(db,1,&c).unwrap_err().to_string().contains("injected"));
        assert_eq!(page(db,1,json!({}))?,stable);
        assert_eq!(scalar(db,"SELECT COUNT(*) FROM attributes")?,1);
        Ok(())
    }).await
}

#[tokio::test]
async fn bgp_route_group_bulk_delete() -> Result<()> {
    database(|db|{
        let target=json!({"groupId":"target","prefix":"192.0.2.1","mask":32,"count":3});
        put(db,8,&target)?;
        put(db,8,&json!({"groupId":"other","prefix":"192.0.2.4","dqpn":0}))?;
        put(db,8,&json!({"prefix":"192.0.2.5"}))?;
        let before=page(db,8,json!({}))?;
        let groups=rib::groups(db)?;
        assert_eq!(before["total"],5);
        db.execute_batch("CREATE TRIGGER abort_metadata BEFORE DELETE ON snapshots BEGIN SELECT RAISE(ABORT,'injected group deletion failure'); END;")?;
        assert!(rib::withdraw(db,&target).unwrap_err().to_string().contains("injected group deletion failure"));
        assert_eq!(page(db,8,json!({}))?,before);
        assert_eq!(rib::groups(db)?,groups);
        db.execute_batch("DROP TRIGGER abort_metadata")?;
        assert_eq!(rib::withdraw(db,&target)?["deleted"],3);
        assert_eq!(rib::count(db,8)?,2);
        assert_eq!(page(db,8,json!({"groupId":"other"}))?["total"],1);
        assert_eq!(page(db,8,json!({"groupId":""}))?["total"],1);
        assert_eq!(scalar(db,"SELECT sum(refs) FROM attributes")?,2);
        assert!(rib::withdraw(db,&json!({"groupId":""})).is_err());
        Ok(())
    }).await
}

#[tokio::test]
async fn bgp_family_route_group_store() -> Result<()> {
    database(|db| {
        for id in [8, 9] {
            let mut base = fixture(id);
            let mut zero = base.clone();
            zero["dqpn"] = json!(0);
            let group = json!({"groupId":format!("qp-{id}"),"routes":[base,zero]});
            assert_eq!(put(db, id, &group)?["added"], 2);
            let stored = page(db, id, json!({}))?;
            let r = &stored["list"];
            assert_eq!(r[0]["ip"], base["prefix"]);
            assert_eq!(r[1]["ip"], base["prefix"]);
            assert!(r[0]["dqpn"].is_null());
            assert_eq!(r[1]["dqpn"], 0);
            assert_ne!(r[0]["routeKey"], r[1]["routeKey"]);
            assert_eq!(
                scalar(db, &format!("SELECT count(distinct attr) FROM routes_{id}"))?,
                1
            );
            base["groupId"] = json!("other");
            assert!(put(db, id, &base).is_err());
            assert_eq!(page(db, id, json!({}))?, stored);
            assert_eq!(rib::withdraw(db, &group)?["deleted"], 2);
        }
        Ok(())
    })
    .await
}

#[tokio::test]
async fn bgp_bulk_delete() -> Result<()> {
    database(|db| {
        let source = json!({"groupId":"offline","prefix":"10.20.0.1","mask":32,"count":2051});
        assert_eq!(put(db, 1, &source)?["added"], 2051);
        assert_eq!(rib::withdraw(db, &source)?["deleted"], 2051);
        assert_eq!(rib::count(db, 1)?, 0);
        put(db, 1, &source)?;
        put(db, 2, &fixture(2))?;
        assert_eq!(
            rib::clear(db, 1, &json!({}))?,
            json!({"deleted":2051,"total":0})
        );
        assert_eq!(rib::count(db, 2)?, 1);
        assert_eq!(rib::groups(db)?, json!({"groups":[]}));
        Ok(())
    })
    .await
}

#[tokio::test]
async fn bgp_route_group_snapshots() -> Result<()> {
    database(|db|{
        let mut c=json!({"groupId":"alpha","groupName":"Group alpha","prefix":"10.20.0.1","mask":32,"count":6,"nlriRules":[{"type":"addPath","count":2}],"attributeRules":[{"type":"med","value":77}]});
        assert_eq!(put(db,1,&c)?["added"],6);
        let p=page(db,1,json!({}))?;
        for (i,item) in p["list"].as_array().unwrap().iter().enumerate(){
            assert_eq!(item["ip"],format!("10.20.0.{}",1+i/2));
            assert_eq!(item["pathId"],i%2);
        }
        assert_eq!(rib::groups(db)?["groups"][0]["resultColumns"]["rules"],json!(["addPath","med"]));
        assert_eq!(put(db,1,&c)?["unchanged"],6);
        c["attributeRules"][0]["value"]=json!(78);
        assert_eq!(put(db,1,&c)?["updated"],6);
        c["count"]=json!(2);
        assert_eq!(put(db,1,&c)?["deleted"],4);
        c["prefix"]=json!("203.0.113.1");
        c["count"]=json!(999);
        assert_eq!(rib::withdraw(db,&c)?["deleted"],2);
        assert_eq!(rib::groups(db)?,json!({"groups":[]}));
        Ok(())
    }).await
}

#[tokio::test]
async fn bgp_route_sqlite_store() -> Result<()> {
    database(|db|{
        assert_eq!(scalar(db,"SELECT COUNT(*) FROM families")?,22);
        assert_eq!(scalar(db,"SELECT COUNT(*) FROM sqlite_schema WHERE type='table' AND name GLOB 'routes_[0-9]*'")?,22);
        assert!(family(0).is_err()&&family(23).is_err());
        for f in GENERATED {
            assert_eq!(put(db,f,&fixture(f))?["total"],1,"family {f}");
            let p=page(db,f,json!({}))?;
            assert_eq!(p["total"],1);
            let route=&p["list"][0];
            assert_eq!(route["addressFamily"],f);
            assert!(route["routeKey"].is_string());
            assert_eq!(rib::detail(db,f,route)?,*route);
        }
        assert_eq!(scalar(db,"SELECT sum(refs) FROM attributes")?,20);
        for f in GENERATED {assert_eq!(rib::clear(db,f,&json!({}))?["deleted"],1)}
        assert_eq!(scalar(db,"SELECT COUNT(*) FROM attributes")?,0);
        Ok(())
    }).await
}

#[tokio::test]
async fn bgp_route_storage() -> Result<()> {
    let dir = tempdir()?;
    let file = dir.path().join(RIB_FILE);
    let rib = Rib::open(&file)?;
    rib.run(|db| {
        put(db, 1, &fixture(1))?;
        put(db, 12, &fixture(12))?;
        Ok(())
    })
    .await?;
    let route = one(1, &fixture(1))?;
    let peer = "192.0.2.9".parse()?;
    rib.receive(
        peer,
        wire::BgpUpdate {
            announced: vec![route.nlri],
            attributes: route.attributes,
            ..Default::default()
        },
    )
    .await?;
    rib.run(|db| {
        let p = page(db, 1, json!({}))?;
        assert_eq!(p["total"], 2);
        assert!(p["list"][0]["peerIp"].is_null());
        let inbound = &p["list"][1];
        assert_eq!(inbound["peerIp"], "192.0.2.9");
        assert_eq!(rib::detail(db, 1, inbound)?["source"], "received");
        assert!(rib::delete_one(db, 1, inbound).is_err());
        assert_eq!(rib::count(db, 1)?, 2);
        Ok(())
    })
    .await?;
    drop(rib);
    Rib::open(&file)?
        .run(|db| {
            assert_eq!(rib::count(db, 1)?, 1);
            assert_eq!(rib::count(db, 12)?, 1);
            assert_eq!(page(db, 12, json!({}))?["list"][0]["label"], 16001);
            Ok(())
        })
        .await
}

#[tokio::test]
async fn bgp_route_info_fields() -> Result<()> {
    database(|db|{
        for (id,c,required,absent) in [
            (1,json!({"prefix":"192.0.2.0","mask":24,"nextHop":"192.0.2.254","asPath":"65000 65001"}),&["addressFamily","ip","mask","rd","pathId","nextHop","asPath"][..],&["routeType","originatingRouterIp","sourceIp","groupIp","sourceAs","dqpn","bsid","attrId"][..]),
            (8,json!({"prefix":"10.0.0.1","mask":32,"dqpn":7,"nextHop":"2001:db8::7"}),&["addressFamily","ip","mask","nextHop","dqpn"],&["routeType","originatingRouterIp","sourceIp","groupIp","sourceAs","bsid","attrId"]),
            (6,fixture(6),&["addressFamily","routeType","rd","originatingRouterIp","sourceIp","groupIp","rt"],&["ip","mask","dqpn","bsid","attrId"])
        ] {
            put(db,id,&c)?;
            let route=&page(db,id,json!({}))?["list"][0];
            for k in required {assert!(route.get(*k).is_some(),"missing {k} in {route}")}
            for k in absent {assert!(route.get(*k).is_none(),"unexpected {k} in {route}")}
            if id==1 {assert_eq!(route["rd"],"0:0");assert_eq!(route["pathId"],0);}
        }
        Ok(())
    }).await
}

mod dumps {
    use super::*;
    use base64::{engine::general_purpose::STANDARD, Engine};
    use flate2::{write::GzEncoder, Compression};
    use std::io::Write;

    fn config() -> Result<Config> {
        Config::parse(&speaker(70000, &[1, 2, 12]))
    }
    fn dump(file: &Value) -> Result<Vec<u8>> {
        let bytes = STANDARD.decode(file["base64"].as_str().unwrap())?;
        assert_eq!(file["byteLength"], bytes.len());
        Ok(bytes)
    }
    // Parse RFC 6396 record boundaries independently of the importer.
    fn records(mut bytes: &[u8]) -> Vec<(u16, &[u8])> {
        let mut records = vec![];
        while !bytes.is_empty() {
            assert!(bytes.len() >= 12);
            assert_eq!(&bytes[4..6], &[0, 13]);
            let sub = u16::from_be_bytes(bytes[6..8].try_into().unwrap());
            let len = u32::from_be_bytes(bytes[8..12].try_into().unwrap()) as usize;
            let (body, tail) = bytes[12..].split_at(len);
            records.push((sub, body));
            bytes = tail;
        }
        records
    }
    fn source(id: u8) -> Value {
        let mut c = fixture(id);
        c["nextHop"] = json!(if id == 2 { "2001:db8::1" } else { "192.0.2.10" });
        c["asPath"] = json!("70000 65001");
        c["pathId"] = json!(77);
        c["med"] = json!(10);
        c["localPref"] = json!(200);
        c
    }

    #[tokio::test]
    async fn bgp_mrt_encoder() -> Result<()> {
        database(|db| {
            let config = config()?;
            for (id, sub, prefix) in [
                (1, 2, "18c00002"),
                (2, 4, "4020010db800010000"),
                (12, 6, "3003e811c00002"),
            ] {
                put(db, id, &source(id))?;
                for add in [true, false] {
                    let bytes = dump(&mrt::export(db, &config, id, &json!({"addPath":add}))?)?;
                    let parsed = records(&bytes);
                    assert_eq!(parsed.len(), 2);
                    assert_eq!(parsed[0].0, 1);
                    assert_eq!(
                        parsed[0].1,
                        hex::decode("c000020100084e65744e65787573000102c0000201c000020100011170")?
                    );
                    let (subtype, body) = parsed[1];
                    assert_eq!(subtype, sub + if add { 6 } else { 0 });
                    let mut header = vec![0; 4];
                    if id == 12 {
                        header.extend([0, 1, 4]);
                        if add {
                            header.extend(77u32.to_be_bytes())
                        }
                    }
                    header.extend(hex::decode(prefix)?);
                    header.extend([0, 1, 0, 0]);
                    assert_eq!(&body[..header.len()], header);
                    let mut pos = header.len() + 4;
                    if id != 12 && add {
                        assert_eq!(&body[pos..pos + 4], &77u32.to_be_bytes());
                        pos += 4;
                    }
                    let size = u16::from_be_bytes(body[pos..pos + 2].try_into()?) as usize;
                    assert_eq!(body.len(), pos + 2 + size);
                    let nh = hex::decode(match id {
                        1 => "400304c000020a",
                        2 => "800e111020010db8000000000000000000000001",
                        _ => "800e0504c000020a",
                    })?;
                    assert!(body[pos + 2..].windows(nh.len()).any(|chunk| chunk == nh));
                }
            }
            Ok(())
        })
        .await
    }

    #[tokio::test]
    async fn bgp_mrt_export() -> Result<()> {
        database(|db| {
            let cfg = config()?;
            assert!(mrt::export(db, &cfg, 1, &json!({})).is_err());
            let mut input = source(1);
            input["groupId"] = json!("first");
            input["groupName"] = json!("第一组");
            input["count"] = json!(3);
            put(db, 1, &input)?;
            put(db, 1, &json!({"groupId":"other","prefix":"10.0.0.1"}))?;
            let selected = mrt::export(db, &cfg, 1, &json!({"groupId":"first"}))?;
            assert_eq!(selected["routeCount"], 3);
            assert_eq!(selected["addressFamily"], 1);
            let bytes = dump(&selected)?;
            let records = records(&bytes);
            assert_eq!(records.len(), 4);
            assert_eq!(&records[0].1[6..15], "第一组".as_bytes());
            for (index, (sub, body)) in records[1..].iter().enumerate() {
                assert_eq!(*sub, 8);
                assert_eq!(&body[..4], &(index as u32).to_be_bytes());
                assert_eq!(&body[8..10], &[0, 1]);
            }
            assert_eq!(mrt::export(db, &cfg, 1, &json!({}))?["routeCount"], 4);
            for options in [
                json!({"groupId":"missing"}),
                json!({"groupId":" "}),
                json!({"addPath":1}),
            ] {
                assert!(mrt::export(db, &cfg, 1, &options).is_err());
            }
            assert!(mrt::export(db, &cfg, 3, &json!({})).is_err());
            Ok(())
        })
        .await
    }

    fn record(blob: &mut Vec<u8>, sub: u16, body: Vec<u8>) {
        blob.extend(1700000000u32.to_be_bytes());
        blob.extend(13u16.to_be_bytes());
        blob.extend(sub.to_be_bytes());
        blob.extend((body.len() as u32).to_be_bytes());
        blob.extend(body);
    }
    // The original independent RIB fixtures select the first peer per prefix,
    // retain its Path IDs and discard other peers before decoding attributes.
    fn fixture_bytes() -> Result<Vec<u8>> {
        let mut data = vec![];
        record(
            &mut data,
            1,
            hex::decode(concat!(
                "010101010004746573740002",
                "0202020202c000020100011170",
                "030303030320010db80000000000000000000000010000fde9"
            ))?,
        );
        for (suffix, entries) in [
            (100, vec![(1u16, 0u32), (0, 999), (1, 1)]),
            (101, vec![(0, 0), (1, 2)]),
        ] {
            let mut body = vec![0, 0, 0, 123, 24, 198, 51, suffix];
            body.extend((entries.len() as u16).to_be_bytes());
            for (peer, path) in entries {
                let attrs = hex::decode(if path == 999 {
                    "800e00"
                } else {
                    "4001010040020a0202000111700000fde9400304c000020a8004040000000a400504000000c8c00808fde8000afde8000a"
                })?;
                body.extend(peer.to_be_bytes());
                body.extend(1700000001u32.to_be_bytes());
                body.extend(path.to_be_bytes());
                body.extend((attrs.len() as u16).to_be_bytes());
                body.extend(attrs);
            }
            record(&mut data, 8, body);
        }
        Ok(data)
    }
    #[tokio::test]
    async fn bgp_mrt_import_parser() -> Result<()> {
        database(|db| {
            let data = fixture_bytes()?;
            let input = |bytes: &[u8]| json!({"base64":STANDARD.encode(bytes)});
            let truncated = input(&data[..data.len() - 1]);
            assert!(mrt::import(db, &truncated, &json!(0), 1).is_err());
            assert_eq!(rib::count(db, 1)?, 0);
            let mut gz = GzEncoder::new(vec![], Compression::fast());
            gz.write_all(&data)?;
            assert_eq!(
                mrt::import(db, &input(&gz.finish()?), &json!(0), 1)?["imported"],
                3
            );
            let p = page(db, 1, json!({}))?;
            let routes = p["list"].as_array().unwrap();
            assert_eq!(routes.len(), 3);
            for (r, (ip, id)) in routes.iter().zip([
                ("198.51.100.0", 0),
                ("198.51.100.0", 1),
                ("198.51.101.0", 0),
            ]) {
                assert_eq!(r["ip"], ip);
                assert_eq!(r["pathId"], id);
                assert_eq!(r["asPath"], "70000 65001");
                assert_eq!(r["med"], 10);
                assert_eq!(r["nextHop"], "192.0.2.10");
                assert_eq!(r["localPref"], 200);
                assert_eq!(r["origin"], 0);
            }
            rib::clear(db, 1, &json!({}))?;
            assert_eq!(mrt::import(db, &input(&data), &json!(1), 1)?["imported"], 1);
            assert!(mrt::import(db, &input(&data), &json!(1_000_001), 1).is_err());
            assert!(mrt::import(db, &input(&data), &json!(1), 3).is_err());
            let mut bad_index = data;
            let rib_start = 12 + records(&bad_index)[0].1.len() + 12;
            bad_index[rib_start + 11] = 2;
            assert!(mrt::import(db, &input(&bad_index), &json!(0), 1).is_err());
            Ok(())
        })
        .await
    }

    #[tokio::test]
    async fn bgp_mrt_roundtrip() -> Result<()> {
        database(|db| {
            let cfg = config()?;
            for id in [1, 2, 12] {
                for add in [true, false] {
                    let mut c = source(id);
                    if !add {
                        c["pathId"] = json!(0)
                    }
                    c["count"] = json!(4);
                    c["communities"] = json!("65000:10 65000:10");
                    put(db, id, &c)?;
                    let opts = json!({"addPath":add});
                    let file = mrt::export(db, &cfg, id, &opts)?;
                    let bytes = dump(&file)?;
                    rib::clear(db, id, &json!({}))?;
                    assert_eq!(mrt::import(db, &file, &json!(0), id)?["imported"], 4);
                    let rows = page(db, id, json!({}))?;
                    for row in rows["list"].as_array().unwrap() {
                        for k in ["pathId", "med", "localPref", "asPath", "nextHop"] {
                            assert_eq!(row[k], c[k]);
                        }
                        assert_eq!(row["communities"], json!(["65000:10", "65000:10"]));
                        if id == 12 {
                            assert_eq!(row["label"], 16001)
                        }
                    }
                    let second = dump(&mrt::export(db, &cfg, id, &opts)?)?;
                    for ((s1, a), (s2, b)) in records(&bytes).into_iter().zip(records(&second)) {
                        assert_eq!(s1, s2);
                        if s1 == 1 {
                            assert_eq!(a, b);
                            continue;
                        }
                        let offset = match id {
                            1 => 12,
                            2 => 17,
                            _ if add => 22,
                            _ => 18,
                        };
                        assert_eq!(&a[..offset], &b[..offset]);
                        assert_eq!(&a[offset + 4..], &b[offset + 4..]);
                    }
                    rib::clear(db, id, &json!({}))?;
                }
            }
            Ok(())
        })
        .await
    }
}

#[tokio::test]
async fn bgp_vpn_evpn_storage() -> Result<()> {
    database(|db| {
        for kind in 1..=5 {
            let mut c = evpn(kind);
            c["groupId"] = json!(format!("evpn-{kind}"));
            c["med"] = json!(7);
            assert_eq!(put(db, 3, &c)?["added"], 1);
            let result = page(db, 3, json!({"routeType":kind}))?;
            assert_eq!(result["total"], 1);
            let row = &result["list"][0];
            assert_eq!(row["encapsulationType"], "mpls");
            assert_eq!(row["rd"], "65000:1");
            if kind != 3 {
                assert_eq!(row["esi"], c["esi"])
            }
            if kind != 4 {
                assert_eq!(row["ethernetTagId"], 100)
            }
            if kind == 2 {
                assert_eq!(row["macAddress"], c["macAddress"]);
                assert_eq!(row["ipAddress"], c["ipAddress"]);
            }
            if kind == 5 {
                assert_eq!(row["gatewayIp"], "192.0.2.1");
                assert_eq!(row["ip"], "198.51.100.0");
            }
            c["med"] = json!(8);
            let changed = put(db, 3, &c)?;
            assert_eq!(changed["updated"], 1);
            assert_eq!(changed["deleted"], 0);
            assert_eq!(rib::detail(db, 3, row)?["med"], 8);
            c["groupId"] = json!("conflict");
            assert!(put(db, 3, &c).is_err());
        }
        assert_eq!(
            rib::clear(db, 3, &json!({"routeType":2}))?,
            json!({"deleted":1,"total":4})
        );
        assert_eq!(
            rib::clear(db, 3, &json!({"groupId":"evpn-3","routeType":5}))?["deleted"],
            0
        );
        for id in [4, 5] {
            let mut c = fixture(id);
            put(db, id, &c)?;
            c["rd"] = json!("65000:50");
            assert_eq!(put(db, id, &c)?["total"], 2);
            c["label"] = json!(17777);
            assert_eq!(put(db, id, &c)?["updated"], 1);
            assert_eq!(rib::detail(db, id, &c)?["label"], 17777);
        }
        Ok(())
    })
    .await
}

#[tokio::test]
async fn bgp_ls_storage() -> Result<()> {
    database(|db| {
        for id in [14, 15] {
            let mut c = fixture(id);
            c["groupId"] = json!(format!("ls-{id}"));
            c["routeType"] = json!(3);
            c["prefix"] = json!("192.0.2.0/24");
            c["prefixMetric"] = json!(99);
            c["count"] = json!(3);
            assert_eq!(put(db, id, &c)?["added"], 3);
            let before = page(db, id, json!({}))?;
            let keys = before["list"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v["rawNlri"].as_str().unwrap())
                .collect::<std::collections::HashSet<_>>();
            assert_eq!(keys.len(), 3);
            c["prefixMetric"] = json!(0);
            let result = put(db, id, &c)?;
            assert_eq!(result["updated"], 3);
            assert_eq!(result["deleted"], 0);
            let stable = page(db, id, json!({}))?;
            for i in 0..3 {
                assert_eq!(stable["list"][i]["rawNlri"], before["list"][i]["rawNlri"]);
            }
            let mut conflict = c.clone();
            conflict["groupId"] = json!("conflict");
            conflict["prefix"] = json!("192.0.2.255/24");
            assert!(put(db, id, &conflict).is_err());
            c["routes"] = json!([{"prefix":"10.0.0.1/32"},{"prefix":"invalid"}]);
            assert!(put(db, id, &c).is_err());
            assert_eq!(page(db, id, json!({}))?, stable);
            assert_eq!(rib::withdraw(db, &c)?["deleted"], 3);
        }
        Ok(())
    })
    .await
}

#[tokio::test]
async fn bgp_unreachability_routes() -> Result<()> {
    database(|db| {
        for id in [21, 22] {
            let mut c = fixture(id);
            c["count"] = json!(2);
            c["origin"] = json!(2);
            assert_eq!(put(db, id, &c)?["added"], 2);
            let p = page(db, id, json!({}))?;
            let first = &p["list"][0];
            assert_eq!(first["origin"], 2);
            assert_eq!(first["reporters"], c["reporters"]);
            c["reporters"][0]["reason"] = json!(42);
            c["origin"] = json!(0);
            assert_eq!(put(db, id, &c)?["updated"], 2);
            let r = rib::detail(db, id, first)?;
            assert_eq!(r["routeKey"], first["routeKey"]);
            assert_ne!(r["rawNlri"], first["rawNlri"]);
            assert_eq!(r["reporters"][0]["reason"], 42);
            assert_eq!(r["origin"], 0);
            c["reporters"][0]["reason"] = json!(65536);
            assert!(put(db, id, &c).is_err());
            c["prefix"] = json!(if id == 21 { "10.0.0.1/33" } else { "::1/129" });
            c["reporters"] = first["reporters"].clone();
            assert!(put(db, id, &c).is_err());
            assert_eq!(rib::delete_one(db, id, first)?["deleted"], 1);
        }
        Ok(())
    })
    .await
}

#[tokio::test]
async fn bgp_route_detail_attributes() -> Result<()> {
    database(|db|{
        let c=json!({"prefix":"192.0.2.0/24","attributeRules":[
            {"type":"med","value":0},{"type":"asPath","value":"","prependLocalAs":false},
            {"type":"aggregator","as":4294967295u32,"ip":"192.0.2.254"},
            {"type":"clusterList","value":["192.0.2.2","192.0.2.1","192.0.2.2"]},{"type":"med","value":7},
            {"type":"originatorId","value":"192.0.2.3"},{"type":"atomicAggregate"},
            {"type":"extendedCommunities","value":["rt:65000:100","hex:030c000000000008"]},
            {"type":"custom","typeCode":99,"flags":192,"value":"ff"}]});
        put(db,1,&c)?;
        let r=rib::detail(db,1,&c)?;
        let attrs=&r["pathAttributes"];
        assert_eq!(attrs.as_array().unwrap().len(),9);
        assert_eq!(attrs[0]["value"],0);
        assert_eq!(attrs[1]["value"],"");
        assert_eq!(attrs[2]["value"],json!({"as":4294967295u32,"ip":"192.0.2.254"}));
        assert_eq!(attrs[3]["value"],json!(["192.0.2.2","192.0.2.1","192.0.2.2"]));
        assert_eq!(attrs[4]["value"],7);
        assert_eq!(attrs[6]["value"],true);
        assert_eq!(attrs[8]["typeCode"],99);
        assert_eq!(attrs[8]["flags"],192);
        Ok(())
    }).await
}

async fn report(id: u8, wire_frames: Vec<Vec<u8>>) -> Result<Vec<Value>> {
    let db = Rib::open(Path::new(":memory:"))?;
    let peer: IpAddr = "192.0.2.100".parse()?;
    let ctx = Context::default();
    let mut keys = vec![];
    for frame in wire_frames {
        let monitored = netnexus_bmp_codec::decode_update(&frame, &ctx)?;
        let actual = decoded(&frame, &ctx)?;
        assert_eq!(monitored.announced, actual.announced);
        let n = &actual.announced[0];
        assert_eq!(n.family.app_id(), id);
        keys.push(route::route_key(n));
        db.receive(peer, monitored).await?;
    }
    let count = keys.len();
    let rows = db
        .run(move |conn| {
            let p = page(conn, id, json!({"peerIp":peer}))?;
            assert_eq!(p["total"], count);
            let rows = p["list"].as_array().unwrap().clone();
            for (row, key) in rows.iter().zip(keys) {
                assert_eq!(row["routeKey"], key);
                assert_eq!(row["source"], "received");
                assert_eq!(rib::detail(conn, id, row)?, *row);
            }
            Ok(rows)
        })
        .await?;
    db.reset_peer(peer).await?;
    assert_eq!(db.run(move |conn| rib::count(conn, id)).await?, 0);
    Ok(rows)
}

#[tokio::test]
async fn evpn_bgp_route_report() -> Result<()> {
    let ctx = Context::default();
    let frames = (1..=5)
        .map(|kind| packet(3, &evpn(kind), &ctx))
        .collect::<Result<Vec<_>>>()?;
    let rows = report(3, frames).await?;
    for (i, row) in rows.iter().enumerate() {
        assert_eq!(row["routeType"], i + 1);
        assert!(!row["prefix"].as_str().unwrap().is_empty());
    }
    assert!(rows[1]["prefix"]
        .as_str()
        .unwrap()
        .contains("00:11:22:33:44:55"));
    Ok(())
}

#[tokio::test]
async fn vpnv4_bgp_route_report() -> Result<()> {
    let variants = [
        ("65000:1", 24, 1),
        ("192.0.2.1:100", 32, 1),
        ("70000:7", 16, 2),
        ("65000:2", 25, 2),
        ("192.0.2.1:101", 30, 1),
    ];
    let mut frames = vec![];
    let ctx = Context::default();
    for (index, (rd, mask, count)) in variants.iter().enumerate() {
        let c = json!({"prefix":"203.0.113.0","mask":mask,"rd":rd,"label":16000+index,"nextHop":"192.0.2.254"});
        let mut r = one(4, &c)?;
        if *count == 2 {
            r.nlri.labels.push(20000);
        }
        let msg = Message::Update(wire::BgpUpdate {
            announced: vec![r.nlri],
            attributes: r.attributes,
            ..Default::default()
        });
        let frame = encode_message(&msg, &ctx)?;
        assert_eq!(decoded(&frame, &ctx)?.announced[0].labels.len(), *count);
        frames.push(frame);
    }
    let rows = report(4, frames).await?;
    for (i, (rd, mask, _)) in variants.iter().enumerate() {
        assert_eq!(rows[i]["rd"], *rd);
        assert_eq!(rows[i]["mask"], *mask);
        assert_eq!(rows[i]["label"], 16000 + i);
        assert_eq!(rows[i]["nextHop"], "192.0.2.254");
    }
    Ok(())
}

#[tokio::test]
async fn flowspec_ls_bgp_route_report() -> Result<()> {
    let ctx = Context::default();
    for (id, raw, prefix) in [
        (10, "080118c00002038106", "192.0.2.0/24"),
        (11, "0a01200020010db8038106", "2001:db8::/32"),
    ] {
        let n = wire::Nlri {
            family: family(id)?,
            raw: hex::decode(raw)?,
            ..Default::default()
        };
        let attributes = wire::Attributes {
            origin: Some(wire::Origin::Igp),
            ..Default::default()
        };
        let msg = Message::Update(wire::BgpUpdate {
            announced: vec![n],
            attributes,
            ..Default::default()
        });
        let frame = encode_message(&msg, &ctx)?;
        let routes = report(id, vec![frame]).await?;
        let display = routes[0]["prefix"].as_str().unwrap();
        assert!(display.contains(prefix), "{display}");
    }
    for id in [14, 15] {
        let mut c = fixture(id);
        let mut frames = vec![packet(id, &c, &ctx)?];
        c["routeType"] = json!(3);
        c["prefix"] = json!("192.0.2.0/24");
        frames.push(packet(id, &c, &ctx)?);
        let rows = report(id, frames).await?;
        assert_eq!(rows[0]["routeType"], 1);
        assert_eq!(rows[1]["routeType"], 3);
    }
    Ok(())
}

#[tokio::test]
async fn route_views_streaming() -> Result<()> {
    use base64::{engine::general_purpose::STANDARD, Engine};
    use flate2::{write::GzEncoder, Compression};
    use std::io::Write;

    database(|db| {
        let mut fixture = vec![];
        for index in 0..1200u16 {
            let mut body = [0u8; 22];
            let [high, low] = index.to_be_bytes();
            body[4..9].copy_from_slice(&[10, high, low, 1, 32]);
            fixture.extend([0, 0, 0, 0, 0, 12, 0, 1, 0, 0, 0, 22]);
            fixture.extend(body);
        }
        let input = |bytes: &[u8]| json!({"base64":STANDARD.encode(bytes)});
        let result = mrt::import(db, &input(&fixture), &json!(600), 1)?;
        assert_eq!(result["imported"], 600);
        let page = rib::page(db, 1, &[json!(1), json!(1), json!(600)])?;
        assert_eq!(page["total"], 600);
        assert_eq!(page["list"][0]["ip"], "10.0.0.1");
        assert_eq!(page["list"][599]["ip"], "10.2.87.1");
        for row in page["list"].as_array().unwrap() {
            assert_eq!(row["mask"], 32);
            assert_eq!(row["pathId"], 0);
            assert_eq!(row["asPath"], "");
            assert!(row["med"].is_null() && row["localPref"].is_null());
        }
        rib::clear(db, 1, &json!({}))?;
        let mut gzip = GzEncoder::new(vec![], Compression::fast());
        gzip.write_all(&fixture)?;
        assert_eq!(
            mrt::import(db, &input(&gzip.finish()?), &json!(5), 1)?["imported"],
            5
        );
        let corrupt = [0, 0, 0, 0, 0, 12, 0, 1, 4, 0, 0, 1];
        assert!(mrt::import(db, &input(&corrupt), &json!(1), 1).is_err());
        assert!(mrt::import(db, &json!("missing.mrt"), &json!(1), 1).is_err());
        fixture.truncate(7 * 34);
        fixture.extend(corrupt);
        assert_eq!(
            mrt::import(db, &input(&fixture), &json!(7), 1)?["imported"],
            7
        );
        assert!(mrt::import(db, &input(&fixture), &json!(8), 1).is_err());
        assert_eq!(rib::count(db, 1)?, 7);
        Ok(())
    })
    .await
}
