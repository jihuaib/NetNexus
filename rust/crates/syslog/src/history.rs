#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn window_paging_lag_and_clear_do_not_reset_ids() {
        let (events, mut subscription) = broadcast::channel(2);
        let sink = Sink {
            history: Arc::default(),
            events,
            limit: 8192,
        };
        let addr = "127.0.0.1:9000".parse().unwrap();
        for _ in 0..=HISTORY_LIMIT {
            sink.record(addr, "UDP", b"<13>log", Outcome::Complete)
                .await;
        }
        assert!(matches!(
            subscription.recv().await,
            Err(broadcast::error::RecvError::Lagged(_))
        ));
        {
            let history = sink.history.lock().await;
            assert_eq!(history.stats()["messageCount"], 500);
            assert!(history.detail(1).is_none());
            let page = history.list(&json!({"page":"2","pageSize":999}));
            assert_eq!(page["list"][0]["id"], 401);
            assert!(page["list"][0]["rawMessage"].is_null());
            assert_eq!(page["list"].as_array().unwrap().len(), 100);
            assert_eq!(history.list(&json!({"page":u64::MAX}))["list"], json!([]));
            assert_eq!(history.list(&json!({"pageSize":-1}))["pageSize"], 20);
        }
        sink.clear().await;
        sink.record(addr, "UDP", b"<13>next", Outcome::Complete)
            .await;
        let history = sink.history.lock().await;
        assert_eq!(history.stats()["totalReceived"], 502);
        assert_eq!(history.detail(502).unwrap()["message"], "next");
        assert!(history.detail(501).is_none());
    }

    #[test]
    fn unicode_summary_truncates_on_character_boundaries() {
        assert_eq!(summarize("  甲\n\t  乙  "), "甲 乙");
        assert_eq!(
            summarize(&"字".repeat(161)),
            format!("{}...", "字".repeat(157))
        );
    }
}
