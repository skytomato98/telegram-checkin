use serde_json::json;
use telegram_checkin::Engine;

#[tokio::test]
async fn native_ui_commands_save_reload_and_validate_without_network_workers() {
    let directory = std::env::temp_dir().join(format!(
        "checkin-gpui-test-{}-{}",
        std::process::id(),
        rand::random::<u64>()
    ));
    std::fs::create_dir_all(&directory).unwrap();
    // This integration test runs in its own process, before starting any engine workers.
    unsafe {
        std::env::set_var("TELEGRAM_CHECKIN_DATA_DIR", &directory);
    }
    std::fs::write(
        directory.join("config.json"),
        serde_json::to_vec(
            &json!({"schedules":[],"auto_reply":{"enabled":false,"user_id":"6072269840"}}),
        )
        .unwrap(),
    )
    .unwrap();
    std::fs::write(directory.join("records.json"), b"{}").unwrap();
    let config = json!({
        "schedules": [{"id":"work-test","folder_name":"saved","message":"上班打卡","checkin_kind":"work",
            "hour_start":8,"hour_end":9,"minute_start":0,"minute_end":29,"weekdays":[0,1,2,3,4],
            "follow_others":true,"minimum_peers":3,"fallback_minute_of_day":525}],
        "auto_reply":{"enabled":false,"user_id":"6072269840"}
    });
    let engine = Engine::open(false).unwrap();
    assert_eq!(engine.status().unwrap()["schedule_enabled"], false);
    let saved = engine.command("save_config", config.clone()).await.unwrap();
    assert_eq!(saved["schedules"][0]["id"], "work-test");
    assert!(engine.take_events().is_empty());
    let mut invalid = config.clone();
    invalid["schedules"][0]["minute_end"] = json!(60);
    assert!(engine.command("save_config", invalid).await.is_err());
    assert_eq!(engine.config(), saved);
    engine.command("start", json!({})).await.unwrap();
    assert_eq!(engine.status().unwrap()["schedule_enabled"], true);
    engine.command("stop", json!({})).await.unwrap();
    assert_eq!(engine.status().unwrap()["schedule_enabled"], false);
    assert!(engine.command("logs", json!({})).await.unwrap().is_array());
    let script = "// 中文🍎\nawait Promise.resolve();\nreturn document.title;";
    engine
        .command("webview_save_script", json!({"script": script}))
        .await
        .unwrap();
    let loaded = engine
        .command("webview_load_script", json!({}))
        .await
        .unwrap();
    assert_eq!(loaded["script"], script);
    for args in [
        json!({}),
        json!({"webview_id":"view", "script":"return 1", "timeout_ms":60001}),
        json!({"webview_id":"view", "script":"return 1", "timeout_ms":-1}),
    ] {
        assert!(engine.command("webview_eval", args).await.is_err());
    }
    assert!(
        engine
            .command("webview_open", json!({"target":"saved"}))
            .await
            .is_err()
    );
    assert!(
        engine
            .command(
                "webview_open_eval",
                json!({"target":"@hub_oa_prod_bot", "script":"", "timeout_ms":10000})
            )
            .await
            .is_err()
    );
    assert!(
        engine
            .command(
                "webview_open_eval",
                json!({"target":"@hub_oa_prod_bot", "script":"return 1", "timeout_ms":60001})
            )
            .await
            .is_err()
    );
    let oversized = "a".repeat(256 * 1024 + 1);
    assert!(
        engine
            .command("webview_save_script", json!({"script": oversized}))
            .await
            .is_err()
    );
    assert_eq!(
        engine
            .command("webview_load_script", json!({}))
            .await
            .unwrap()["script"],
        script
    );
    drop(engine);
    let restored = Engine::open(false).unwrap();
    assert_eq!(restored.config(), saved);
    assert_eq!(restored.status().unwrap()["schedule_enabled"], false);
    drop(restored);
    std::fs::remove_dir_all(directory).unwrap();
}
