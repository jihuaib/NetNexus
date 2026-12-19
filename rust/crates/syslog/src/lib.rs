#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_validation_and_json_defaults() {
        let defaults: Config = serde_json::from_value(json!({})).unwrap();
        assert_eq!(
            json!(defaults),
            json!({"port":514, "enableUdp":true, "enableTcp":true, "maxMessageLength":8192})
        );
        for config in [
            json!({"port":0}),
            json!({"enableUdp":false,"enableTcp":false}),
            json!({"maxMessageLength":127}),
            json!({"maxMessageLength":65536}),
        ] {
            assert!(serde_json::from_value::<Config>(config)
                .unwrap()
                .validate()
                .is_err());
        }
        assert!(serde_json::from_value::<Config>(json!({"port":65536})).is_err());
    }
}
