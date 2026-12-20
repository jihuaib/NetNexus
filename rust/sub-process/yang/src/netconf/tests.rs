use super::*;

fn connected() -> (Netconf, mpsc::Receiver<String>, broadcast::Receiver<Value>) {
    let (events, stream) = broadcast::channel(64);
    let (writer, requests) = mpsc::channel(16);
    let client = Netconf::new(events);
    client.0.state.lock().unwrap().connected(
        json!({"profileId":"probe","sessionId":"12","capabilities":[
            "urn:ietf:params:netconf:capability:notification:1.0",
            format!("{SN}?module=ietf-subscribed-notifications&features=encode-xml,xpath,subtree"),
            format!("{PUSH}?module=ietf-yang-push&features=on-change")
        ]}),
        writer,
    );
    (client, requests, stream)
}

fn receive(client: &Netconf, xml: &str) {
    let compact = (xml.len() > INLINE_REPLY_BYTES)
        .then(|| rpc::compact_envelope(xml).unwrap())
        .flatten();
    client
        .0
        .state
        .lock()
        .unwrap()
        .receive(xml.to_owned(), compact)
        .unwrap();
}

fn message_id(xml: &str) -> String {
    Document::parse(xml)
        .unwrap()
        .root_element()
        .attribute("message-id")
        .unwrap()
        .to_owned()
}

#[tokio::test]
async fn large_reply_preserves_wire_bytes_and_direct_errors() {
    let (client, mut requests, _) = connected();
    let data = "<port>上海</port>".repeat(50_000);
    let reply = format!(
        r#"<?xml version="1.0"?>
        <nc:rpc-reply xmlns:nc="{BASE}" message-id="a">
        <nc:data><nc:data><!-- </nc:data> --><![CDATA[</nc:data>]]></nc:data>
        {data}<nc:rpc-error/><nc:ok/>{data}</nc:data>
        <nc:rpc-error>
          <nc:error-tag>operation-failed</nc:error-tag>
          <nc:error-message xml:lang="zh">设备拒绝</nc:error-message>
          <nc:error-info><nc:bad-element>port</nc:bad-element></nc:error-info>
        </nc:rpc-error></nc:rpc-reply>"#
    );
    let envelope = rpc::compact_envelope(&reply).unwrap().unwrap();
    assert!(envelope.len() < 1024);
    let (result, ()) = tokio::join!(
        client.call("sendRpc", json!({"rpc":"<get/>","messageId":"a"})),
        async {
            let request = requests.recv().await.unwrap();
            assert_eq!(message_id(&request), "a");
            receive(&client, &reply);
        }
    );
    let result = result.unwrap();
    assert_eq!(result["replyBytes"], reply.len());
    assert_eq!(result["replyTruncated"], true);
    assert!(result["reply"].as_str().unwrap().len() <= INLINE_REPLY_BYTES);
    assert_eq!(result["ok"], false);
    assert!(result.get("xml").is_none() && result.get("data").is_none());
    assert_eq!(result["errors"].as_array().unwrap().len(), 1);
    let error = &result["errors"][0];
    assert_eq!(error["tag"], "operation-failed");
    assert_eq!(error["message"], "设备拒绝");
    assert_eq!(error["messageLanguage"], "zh");
    assert_eq!(error["info"]["bad-element"], "port");
    for _ in 0..2 {
        let saved = client
            .call("saveRpcReply", json!({"token":result["replyFileToken"]}))
            .await
            .unwrap();
        assert_eq!(
            saved["content"].as_str().unwrap().as_bytes(),
            reply.as_bytes()
        );
    }
    assert!(client
        .call("saveRpcReply", json!({"token":"unknown"}))
        .await
        .is_err());
}

#[tokio::test]
async fn extracted_config_keeps_namespaces_and_rejects_edit_attributes() {
    let (client, mut requests, _) = connected();
    for attrs in ["", r#"nc:operation="delete""#, r#"operation="remove""#] {
        let (result, ()) = tokio::join!(
            client.call(
                "executeOperation",
                json!({"operation":"get-config","extractConfig":true})
            ),
            async {
                let id = message_id(&requests.recv().await.unwrap());
                receive(
                    &client,
                    &format!(
                        r#"<nc:rpc-reply xmlns:nc="{BASE}" xmlns:d="urn:device" message-id="{id}"><nc:data xmlns="urn:default"><d:box><port {attrs}>one</port></d:box></nc:data></nc:rpc-reply>"#
                    ),
                );
            }
        );
        if attrs.is_empty() {
            let result = result.unwrap();
            let doc = Document::parse(result["configXml"].as_str().unwrap()).unwrap();
            assert!(doc.root_element().has_tag_name((BASE, "config")));
            assert!(doc
                .descendants()
                .any(|n| n.has_tag_name(("urn:device", "box"))));
            assert!(doc
                .descendants()
                .any(|n| n.has_tag_name(("urn:default", "port"))));
        } else {
            assert_eq!(
                error_data(&result.unwrap_err())["code"],
                "NETCONF_CONFIG_UNSAFE_OPERATION"
            );
        }
    }
}

#[tokio::test]
async fn cancellation_quarantines_a_late_reply() {
    let (client, mut requests, _) = connected();
    let rpc = json!({"rpc":"<get/>","messageId":"late","operationId":"op"});
    let (result, ()) = tokio::join!(client.call("sendRpc", rpc.clone()), async {
        requests.recv().await.unwrap();
        client
            .call("cancelOperation", json!({"operationId":"op"}))
            .await
            .unwrap();
        let blocked = client.call("sendRpc", rpc).await;
        assert!(blocked.is_err() && requests.try_recv().is_err());
        receive(
            &client,
            &format!(r#"<rpc-reply xmlns="{BASE}" message-id="late"><ok/></rpc-reply>"#),
        );
    });
    assert_eq!(
        error_data(&result.unwrap_err())["code"],
        "NETCONF_RPC_CANCELLED"
    );
    let state = client.0.state.lock().unwrap();
    assert!(state.pending.is_empty() && state.retired.is_empty());
}

#[tokio::test]
async fn inventory_falls_back_to_hello_when_all_three_sources_fail() {
    let (client, mut requests, _) = connected();
    let (result, ()) = tokio::join!(
        client.call("discoverModules", json!({"profileId":"probe"})),
        async {
            for term in ["yang-library", "modules-state", "netconf-state"] {
                let request = requests.recv().await.unwrap();
                assert!(request.contains(term));
                let id = message_id(&request);
                receive(
                    &client,
                    &format!(
                        r#"<rpc-reply xmlns="{BASE}" message-id="{id}"><rpc-error><error-tag>access-denied</error-tag></rpc-error></rpc-reply>"#
                    ),
                );
            }
        }
    );
    let result = result.unwrap();
    assert_eq!(result["source"], "hello");
    assert_eq!(result["attempts"].as_array().unwrap().len(), 4);
    assert_eq!(result["modules"].as_array().unwrap().len(), 2);
    let state = client.0.state.lock().unwrap();
    assert_eq!(state.info["capabilityDiscoveryPending"], false);
    assert_eq!(state.info["supportsYangPush"], true);
}

#[tokio::test]
async fn notifications_follow_the_publisher_and_recover_from_invalid_snapshots() {
    let (client, mut requests, mut events) = connected();
    let notify = |event: &str| {
        receive(
            &client,
            &format!(
                r#"<notification xmlns="{NOTIFICATION}"><eventTime>2026-01-01T00:00:00Z</eventTime>{event}</notification>"#
            ),
        )
    };
    let subscription = json!({"operation":"establish-subscription","targetType":"datastore",
        "datastore":"operational","updateTrigger":"on-change","syncOnStart":false});
    let (result, ()) = tokio::join!(client.call("executeOperation", subscription), async {
        let id = message_id(&requests.recv().await.unwrap());
        receive(
            &client,
            &format!(
                r#"<rpc-reply xmlns="{BASE}" message-id="{id}"><id xmlns="{SN}">12</id></rpc-reply>"#
            ),
        );
        notify(&format!(
            r#"<push-update xmlns="{PUSH}"><id>12</id></push-update>"#
        ));
    });
    let result = result.unwrap();
    let first = std::iter::from_fn(|| events.try_recv().ok())
        .find(|e| e["type"] == "netconf:notification")
        .unwrap();
    assert_eq!(
        first["data"]["subscriptionId"],
        result["subscription"]["id"]
    );
    let tracked = || client.0.state.lock().unwrap().subscriptions[0].clone();
    notify(&format!(
        r#"<subscription-suspended xmlns="{SN}"><id>bad</id></subscription-suspended>"#
    ));
    assert_eq!(tracked()["state"], "ACTIVE");
    notify(&format!(
        r#"<subscription-modified xmlns="{SN}"><id>12</id></subscription-modified>"#
    ));
    assert_eq!(tracked()["state"], "UNKNOWN");
    let resync = client
        .call(
            "executeOperation",
            json!({"operation":"resync-subscription","id":"12"}),
        )
        .await
        .unwrap_err();
    assert_eq!(
        error_data(&resync)["code"],
        "NETCONF_SUBSCRIPTION_STATE_UNKNOWN"
    );
    notify(&format!(
        r#"<subscription-modified xmlns="{SN}" xmlns:yp="{PUSH}" xmlns:ds="{DS}"><id>12</id>
        <yp:datastore>ds:operational</yp:datastore><yp:periodic><yp:period>50</yp:period></yp:periodic></subscription-modified>"#
    ));
    assert_eq!(tracked()["state"], "ACTIVE");
    assert_eq!(tracked()["period"], 50);
    assert_eq!(tracked()["syncOnStart"], false);
    notify(&format!(
        r#"<subscription-terminated xmlns="{SN}"><id>12</id></subscription-terminated>"#
    ));
    assert_eq!(tracked()["state"], "TERMINATED");
}

#[tokio::test]
async fn establishing_can_use_features_from_an_in_flight_inventory() {
    let (client, mut requests, _) = connected();
    {
        let mut state = client.0.state.lock().unwrap();
        state.info["capabilities"] = json!([]);
        inventory::apply_support(&mut state.info, &Value::Null);
    }
    let (inventory, subscription, ()) = tokio::join!(
        biased;
        client.call("discoverModules",json!({"profileId":"probe"})),
        client.call("executeOperation",json!({"profileId":"probe","operation":"establish-subscription","stream":"NETCONF"})),
        async {
            let request = requests.recv().await.unwrap();
            assert!(request.contains("yang-library"));
            let id = message_id(&request);
            let reply = format!(r#"<rpc-reply xmlns="{BASE}" message-id="{id}"><data>
              <yang-library xmlns="urn:ietf:params:xml:ns:yang:ietf-yang-library">
              <module-set><name>main</name>
                <module><name>ietf-subscribed-notifications</name><feature>encode-xml</feature></module>
                <import-only-module><name>ietf-yang-push</name><feature>on-change</feature></import-only-module>
              </module-set></yang-library></data></rpc-reply>"#);
            receive(&client, &reply);
            let request = requests.recv().await.unwrap();
            assert!(request.contains("establish-subscription"));
            let id = message_id(&request);
            receive(&client,&format!(r#"<rpc-reply xmlns="{BASE}" message-id="{id}"><id xmlns="{SN}">0</id></rpc-reply>"#));
        }
    );
    assert_eq!(inventory.unwrap()["source"], "rfc8525");
    assert_eq!(
        subscription.unwrap()["subscription"]["publisherSubscriptionId"],
        "0"
    );
    let state = client.0.state.lock().unwrap();
    assert_eq!(state.info["supportsSubscribedNotifications"], true);
    assert_eq!(state.info["supportsYangPush"], false);
}

#[tokio::test]
async fn disconnection_rejects_outstanding_rpcs_with_original_context() {
    let (client, mut requests, _) = connected();
    let (response, xml) = tokio::join!(
        client.call(
            "sendRpc",
            json!({"rpc":"<get/>","messageId":"99","operationId":"first"})
        ),
        async {
            let xml = requests.recv().await.unwrap();
            let mismatch = client
                .call(
                    "cancelOperation",
                    json!({"profileId":"other","operationId":"first"}),
                )
                .await
                .unwrap_err();
            assert_eq!(
                error_data(&mismatch)["code"],
                "NETCONF_RPC_CANCEL_PROFILE_MISMATCH"
            );
            client.0.state.lock().unwrap().stop("connection-lost");
            xml
        }
    );
    let error = error_data(&response.unwrap_err());
    assert_eq!(error["code"], "NETCONF_DISCONNECTED");
    assert_eq!(error["details"]["messageId"], "99");
    assert_eq!(error["details"]["requestXml"], xml);
}
