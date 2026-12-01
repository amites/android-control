use super::*;

fn args(v: Value) -> Map<String, Value> {
    v.as_object().cloned().unwrap()
}

#[tokio::test]
async fn input_delivery_is_independent_of_field_and_screen_readback() {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    let socket = PathBuf::from(format!("/tmp/actl-single-input-{}.sock", std::process::id()));
    let server = McpServer { socket: socket.clone(), task: false, lease: None };
    let call = |name, args: Value| {
        let req = CallToolRequestParams::new(name).with_arguments(args.as_object().unwrap().clone());
        let server = &server;
        async move {
            let CallToolResponse::Complete(result) = server.call_tool_inner(req).await.unwrap() else { panic!() };
            result
        }
    };
    let tap = json!({"x": 1, "y": 2});
    let unavailable = call("android_tap", tap.clone()).await;
    let data = unavailable.structured_content.unwrap();
    assert_eq!(data["delivery"], "not_sent");
    assert_eq!(data["stage"], "connect");

    let listener = tokio::net::UnixListener::bind(&socket).unwrap();
    let exchanges = [
        ("tap", None), // request reached daemon, reply lost
        ("tap", Some(Response::text("Tapped"))),
        ("settle", Some(Response::text("Settled"))),
        ("screenshot", Some(Response::error("controlled device changed to phone-B"))),
        ("tap", Some(Response::text("Tapped"))),
        ("settle", Some(Response::error("lost settle"))),
        (
            "list_elements",
            Some(Response::text_data(
                "items",
                Default::default(),
                Some(protocol::Data::Elements {
                    elements: vec![],
                    matched_count: Some(3),
                    truncated: Some(true),
                    incomplete: None,
                    incomplete_reason: None,
                }),
            )),
        ),
        (
            "type_text",
            Some(Response::text_with("Typed", protocol::Outcome { field_verified: Some(false), ..Default::default() })),
        ),
        ("alert_check", Some(Response::text(""))),
        ("type_text", Some(Response::error("field mismatch").with_failure(Delivery::Sent, FailureStage::Readback))),
        (
            "tap_element",
            Some(Response::text_with("No match", protocol::Outcome { tapped_nothing: true, ..Default::default() })),
        ),
        ("alert_check", Some(Response::text(""))),
    ];
    let daemon = async {
        let mut first_snapshot = true;
        for (op, reply) in exchanges {
            let mut peer = loop {
                let (mut peer, _) = listener.accept().await.unwrap();
                let mut line = String::new();
                BufReader::new(&mut peer).read_line(&mut line).await.unwrap();
                let request: Value = serde_json::from_str(&line).unwrap();
                if request["op"] == "daemon" {
                    // Old daemon snapshot: only the controlled device's serial is needed.
                    let snapshot = if std::mem::take(&mut first_snapshot) {
                        Response::text(r#"{"device":null}"#)
                    } else {
                        Response::text(r#"{"device":{"serial":"phone-A"}}"#)
                    };
                    peer.write_all(format!("{}\n", json!(snapshot)).as_bytes()).await.unwrap();
                    continue;
                }
                assert_eq!(request["op"], op);
                assert_eq!(request[protocol::EXPECT_SERIAL], "phone-A", "{request}");
                break peer;
            };
            if let Some(reply) = reply {
                peer.write_all(format!("{}\n", json!(reply)).as_bytes()).await.unwrap();
            }
        }
    };
    let actions = async {
        let missing = call("android_tap", tap.clone()).await;
        let data = missing.structured_content.unwrap();
        assert_eq!(data["delivery"], "not_sent");
        assert_eq!(data["stage"], "preflight");

        let lost = call("android_tap", tap).await;
        assert_eq!(lost.is_error, Some(true));
        let data = lost.structured_content.unwrap();
        assert_eq!(data["delivery"], "unknown");
        assert_eq!(data["stage"], "reply");

        let tapped = call("android_tap", json!({"x":1,"y":2,"then":"screenshot"})).await;
        assert_ne!(tapped.is_error, Some(true));
        let data = tapped.structured_content.unwrap();
        assert_eq!(data["delivery"], "sent");
        assert_eq!(data["stage"], "readback");
        assert_eq!(data["readback"], json!({"settle":"ok", "screen":"failed"}));

        let listed = call("android_tap", json!({"x":1,"y":2,"then":"elements"})).await;
        assert_ne!(listed.is_error, Some(true));
        let data = listed.structured_content.unwrap();
        assert_eq!(data["delivery"], "sent");
        assert_eq!(data["readback"], json!({"settle":"failed", "screen":"ok"}));
        assert_eq!(data["matched_count"], 3);
        assert_eq!(data["truncated"], true);

        let text = json!({"text":"x"});
        let typed = call("android_type_text", text.clone()).await.structured_content.unwrap();
        assert_eq!(typed["delivery"], "sent");
        assert_eq!(typed["readback"]["field"], "unverified");
        let mismatch = call("android_type_text", text.clone()).await;
        assert_eq!(mismatch.is_error, Some(true));
        let data = mismatch.structured_content.unwrap();
        assert_eq!(data["delivery"], "sent");
        assert_eq!(data["readback"]["field"], "failed");

        let missed = call("android_tap_element", text).await;
        assert_ne!(missed.is_error, Some(true));
        assert_eq!(missed.structured_content.unwrap()["delivery"], "not_sent");
    };
    tokio::time::timeout(Duration::from_secs(4), async { tokio::join!(daemon, actions) }).await.unwrap();
    std::fs::remove_file(socket).unwrap();
}

fn has_cjk(s: &str) -> bool {
    s.chars().any(|c| matches!(c, '\u{3000}'..='\u{303f}' | '\u{4e00}'..='\u{9fff}' | '\u{ff00}'..='\u{ffef}'))
}

/// With ANDROID_CONTROL_LANG=en nothing the agent reads up front is Chinese: instructions, tool
/// descriptions, titles and parameter docs (only examples of Chinese input may stay)
#[test]
fn delivery_hints_do_not_repeat_punctuation_or_existing_screen_guidance() {
    actl_l10n::with_lang(actl_l10n::Lang::En, || {
        let mut message = "Focus changed. Inspect the screen.".to_owned();
        add_delivery_hint(&mut message, Delivery::Sent);
        assert_eq!(message, "Focus changed. Inspect the screen. Input was sent.");
    });
    actl_l10n::with_lang(actl_l10n::Lang::Zh, || {
        let mut message = "请求超时，请先截图确认。".to_owned();
        add_delivery_hint(&mut message, Delivery::Unknown);
        assert_eq!(message, "请求超时，请先截图确认。输入可能已送达。");
    });
}

#[test]
fn english_tool_definitions_have_no_chinese() {
    use actl_l10n::{Lang, with_lang};
    with_lang(Lang::En, || {
        assert!(!has_cjk(instructions()), "{}", instructions());
        for t in tools_with(true) {
            let json = serde_json::to_string(&t).unwrap();
            assert!(!has_cjk(&json), "{}: {json}", t.name);
        }
    });
    with_lang(Lang::Zh, || assert!(has_cjk(instructions())));
}

/// scroll 是可选的：不给就和以前一样只看当前屏幕；方向只认 down / up，次数 1 到上限
#[test]
fn tap_element_scroll_search_is_optional_and_checked() {
    let req = |v: Value| to_request("android_tap_element", &args(v));
    let plain = req(json!({"text": "隐私"})).unwrap();
    assert_eq!(
        plain,
        Request::TapElement {
            text: "隐私".into(),
            index: 0,
            max_age_ms: 0,
            scroll: None,
            selector: protocol::ElementSelector::default(),
        }
    );
    let down = req(json!({"text": "隐私", "scroll": "down"})).unwrap();
    let s = |down, max| Some(protocol::ScrollSearch { down, max });
    assert_eq!(
        down,
        Request::TapElement {
            text: "隐私".into(),
            index: 0,
            max_age_ms: 0,
            scroll: s(true, 8),
            selector: protocol::ElementSelector::default(),
        }
    );
    let up = req(json!({"text": "隐私", "scroll": "up", "max_scrolls": 3})).unwrap();
    assert_eq!(
        up,
        Request::TapElement {
            text: "隐私".into(),
            index: 0,
            max_age_ms: 0,
            scroll: s(false, 3),
            selector: protocol::ElementSelector::default(),
        }
    );
    let filtered = req(json!({"text": "搜索", "kind": "Button", "id": "search.go", "match": "exact"})).unwrap();
    assert_eq!(
        filtered,
        Request::TapElement {
            text: "搜索".into(),
            index: 0,
            max_age_ms: 0,
            scroll: None,
            selector: protocol::ElementSelector {
                kind: Some("Button".into()),
                id: Some("search.go".into()),
                mode: protocol::MatchMode::Exact,
            },
        }
    );
    assert!(req(json!({"text": "x", "match": "regex"})).is_err());
    for bad in [
        json!({"text": "x", "scroll": "left"}),
        json!({"text": "x", "scroll": "down", "max_scrolls": 0}),
        json!({"text": "x", "scroll": "down", "max_scrolls": 16}),
        json!({"text": "x", "scroll": true}),
    ] {
        assert!(req(bad).is_err());
    }
    // reused in a batch, the scroll search stays
    let steps = batch_steps(&args(
        json!({"reuse_elements": true, "steps": [{"tool": "android_tap_element", "text": "x", "scroll": "down"}]}),
    ));
    assert!(matches!(&steps.unwrap()[0], Step::Request { req: Request::TapElement { scroll: Some(_), .. }, .. }));
}

/// hold defaults to 0 (a plain swipe, same request as before) and is passed through when given
#[test]
fn swipe_hold_defaults_to_zero() {
    let plain = to_request("android_swipe", &args(json!({"from_x": 1, "from_y": 2, "to_x": 3, "to_y": 4}))).unwrap();
    assert_eq!(plain, Request::Swipe { from: (1.0, 2.0), to: (3.0, 4.0), seconds: 0.3, hold: 0.0 });
    let held = json!({"from_x": 1, "from_y": 2, "to_x": 3, "to_y": 4, "seconds": 0.7, "hold": 0.6});
    let held = to_request("android_swipe", &args(held)).unwrap();
    assert_eq!(held, Request::Swipe { from: (1.0, 2.0), to: (3.0, 4.0), seconds: 0.7, hold: 0.6 });
    assert!(
        to_request("android_swipe", &args(json!({"from_x": 1, "from_y": 2, "to_x": 3, "to_y": 4, "hold": "x"})))
            .is_err()
    );
}

/// one_gesture 把全是坐标点击的批量并成一个 TapSequence；混了别的步骤就报错，一步都不执行
#[test]
fn one_gesture_turns_taps_into_one_sequence() {
    let steps = batch_steps(&args(json!({"one_gesture": true, "steps": [
        {"tool": "android_tap", "x": 60, "y": 548},
        {"tool": "android_tap", "x": 23, "y": 548.5}
    ]})));
    let req = Request::TapSequence { points: vec![(60.0, 548.0), (23.0, 548.5)] };
    assert_eq!(steps, Ok(vec![Step::Request { tool: "android_tap".into(), req }]));
    for other in [
        json!({"tool": "android_tap_element", "text": "1"}),
        json!({"tool": "wait", "seconds": 0.1}),
        json!({"tool": "android_type_text", "text": "1"}),
    ] {
        let steps = json!({"one_gesture": true, "steps": [{"tool": "android_tap", "x": 1, "y": 2}, other]});
        assert!(batch_steps(&args(steps)).is_err());
    }
    // without it a batch of taps stays step by step
    let steps = batch_steps(&args(json!({"steps": [{"tool": "android_tap", "x": 1, "y": 2}]}))).unwrap();
    assert_eq!(
        steps,
        vec![Step::Request { tool: "android_tap".into(), req: Request::Tap { x: 1.0, y: 2.0, count: 1 } }]
    );
    // a step's count can't go into one gesture: an error, not one tap
    let steps = json!({"one_gesture": true, "steps": [{"tool": "android_tap", "x": 1, "y": 2, "count": 2}]});
    assert!(batch_steps(&args(steps)).is_err());
}

/// android_tap 不带 count 是点一下；count 要是 1 到 MAX_TAP_COUNT 的整数，给错了报错、不点，不悄悄改成 1
#[test]
fn tap_count_defaults_to_one_and_rejects_out_of_range() {
    let tap = |v: Value| to_request("android_tap", &args(v));
    assert_eq!(tap(json!({"x": 1, "y": 2})), Ok(Request::Tap { x: 1.0, y: 2.0, count: 1 }));
    assert_eq!(tap(json!({"x": 1, "y": 2, "count": 5})), Ok(Request::Tap { x: 1.0, y: 2.0, count: 5 }));
    for bad in [json!(0), json!(11), json!(2.5), json!(-1), json!("two")] {
        assert!(tap(json!({"x": 1, "y": 2, "count": bad})).is_err(), "{bad}");
    }
    // a batch step takes it too
    let steps = batch_steps(&args(json!({"steps": [{"tool": "android_tap", "x": 1, "y": 2, "count": 2}]})));
    let req = Request::Tap { x: 1.0, y: 2.0, count: 2 };
    assert_eq!(steps, Ok(vec![Step::Request { tool: "android_tap".into(), req }]));
}

#[test]
fn scroll_collection_is_bounded_and_changes_the_viewport() {
    let req = |v| {
        let args = args(v);
        check_args("android_scroll_collect", &args, &[], true)?;
        to_request("android_scroll_collect", &args)
    };
    let r = req(json!({"scroll": "up", "max_scrolls": 1, "filter": "Cell", "until": "General", "limit": 3})).unwrap();
    assert_eq!(
        r,
        Request::ScrollCollect(protocol::ScrollCollect {
            down: false,
            max_scrolls: 1,
            filter: "Cell".into(),
            until: "General".into(),
            limit: 3,
            x: None,
        })
    );
    // a tablet two-pane layout's left pane
    let Request::ScrollCollect(scan) = req(json!({"x": 160})).unwrap() else { panic!() };
    assert_eq!(scan.x, Some(160.0));
    assert!(r.is_device_action());
    assert!(req(json!({})).is_ok());
    for bad in [
        json!({"scroll":"left"}),
        json!({"max_scrolls":0}),
        json!({"max_scrolls":16}),
        json!({"limit":0}),
        json!({"limit":151}),
        json!({"limit":2.5}),
        json!({"x":-1}),
        json!({"x":"sidebar"}),
        json!({"max_scroll":2}),
    ] {
        assert!(req(bad.clone()).is_err(), "{bad}");
    }
    let result = to_result(Response::text_data(
        "row limit reached",
        Default::default(),
        Some(protocol::Data::ScrollCollection {
            stop_reason: protocol::ScrollStop::Limit,
            scrolls: 2,
            rows: vec![protocol::ScrollRow {
                kind: "Cell".into(),
                label: "One".into(),
                name: "".into(),
                value: "".into(),
            }],
            matched: None,
        }),
    ));
    let data = result.structured_content.unwrap();
    assert_eq!(data["stop_reason"], "limit");
    assert_eq!(data["rows"][0]["label"], "One");
    assert!(data["matched"].is_null());
}

#[test]
fn alert_check_after_actions_but_not_buttons_or_reads() {
    assert!(wants_alert_check(&Request::Swipe { from: (0.0, 0.0), to: (1.0, 1.0), seconds: 0.3, hold: 0.0 }));
    assert!(wants_alert_check(&Request::LaunchApp { app: "微信".into() }));
    assert!(!wants_alert_check(&Request::PressButton { button: "home".into() }));
    assert!(!wants_alert_check(&Request::TerminateApp { app: "微信".into() }));
    assert!(!wants_alert_check(&Request::Status));
}

#[test]
fn toolkit_tools_plus_wait_for_batch_and_devices() {
    let names: Vec<_> = tools().iter().map(|t| t.name.to_string()).collect();
    assert_eq!(names.len(), 19);
    // the developer tools only with ANDROID_CONTROL_DEV_TOOLS
    let dev: Vec<_> = tools_with(true).iter().skip(19).map(|t| t.name.to_string()).collect();
    assert_eq!(dev, DEV_TOOLS);
    assert_eq!(tools_with(false).len(), 19);
    assert!(names.contains(&"android_wait_for_device".to_owned()));
    assert!(tools_with(true).len() == 19 + DEV_TOOLS.len() && DEV_TOOLS.len() == 9);
    for n in [
        "android_status",
        "android_screenshot",
        "android_scroll_collect",
        "android_tap_element",
        "android_open_url",
        "android_list_devices",
        "android_select_device",
    ] {
        assert!(names.contains(&n.to_owned()), "{n}");
    }
    for t in tools_with(true).into_iter().filter(|t| t.name != "android_batch") {
        let no_required = t.input_schema.get("required").unwrap().as_array().unwrap().is_empty();
        assert_eq!(to_request(&t.name, &Map::new()).is_ok(), no_required, "{}", t.name);
    }
}

/// 注解与工具实际行为一致：看界面的只读，改界面的不是；每个参数都有说明
#[test]
fn annotations_and_param_docs() {
    for t in tools_with(true) {
        let a = t.annotations.as_ref().unwrap_or_else(|| panic!("{} 没有注解", t.name));
        assert!(a.title.is_some(), "{}", t.name);
        let probe = || {
            let props = t.input_schema["properties"].as_object().unwrap();
            let mut m = Map::new();
            for k in t.input_schema["required"].as_array().unwrap() {
                let k = k.as_str().unwrap();
                let v = match props[k]["type"].as_str() {
                    Some("number") => json!(1),
                    Some("array") => json!([{"tool": "wait", "seconds": 0}]),
                    _ if k == "button" => json!("home"),
                    _ => json!("x"),
                };
                m.insert(k.to_owned(), v);
            }
            m
        };
        let read_only = match to_request(&t.name, &probe()) {
            Ok(r) => !r.is_device_action(),
            Err(_) => false, // android_batch
        };
        assert_eq!(a.read_only_hint, Some(read_only), "{}", t.name);
        for (k, v) in t.input_schema["properties"].as_object().unwrap() {
            let d = v["description"].as_str().unwrap_or_default();
            assert!(!d.is_empty(), "{}.{k} 缺少说明", t.name);
        }
    }
}

#[test]
fn defaults_match_toolkit() {
    assert_eq!(
        to_request("android_list_elements", &Map::new()).unwrap(),
        Request::ListElements {
            filter: String::new(),
            limit: 150,
            max_age_ms: 0,
            keep_locked: false,
            full_text: false
        }
    );
    assert_eq!(
        to_request("android_swipe", &args(json!({"from_x": 1, "from_y": 2, "to_x": 3, "to_y": 4}))).unwrap(),
        Request::Swipe { from: (1.0, 2.0), to: (3.0, 4.0), seconds: 0.3, hold: 0.0 }
    );
    assert_eq!(
        to_request("android_long_press", &args(json!({"x": 1, "y": 2}))).unwrap(),
        Request::LongPress { x: 1.0, y: 2.0, seconds: 1.0 }
    );
    assert_eq!(
        to_request("android_type_text", &args(json!({"text": "设置"}))).unwrap(),
        Request::TypeText { text: "设置".into(), submit: false }
    );
}

#[test]
fn then_is_offered_on_actions_only() {
    let has_then = |name: &str| {
        let t = tools().into_iter().find(|t| t.name == name).unwrap();
        t.input_schema["properties"].get("then").is_some()
    };
    for n in [
        "android_tap",
        "android_tap_element",
        "android_swipe",
        "android_type_text",
        "android_launch_app",
        "android_batch",
    ] {
        assert!(has_then(n), "{n}");
    }
    for n in ["android_status", "android_screenshot", "android_list_elements", "android_wait_for"] {
        assert!(!has_then(n), "{n}");
    }
    let then = |v: Value| parse_then(&args(v)).map(|o| o.then);
    assert_eq!(parse_then(&Map::new()).unwrap(), ThenOpts { then: Then::None, settle_ms: THEN_SETTLE_MS });
    assert_eq!(then(json!({"then": "elements", "then_filter": "设置"})).unwrap(), Then::Elements("设置".into()));
    assert_eq!(then(json!({"then": "screenshot"})).unwrap(), Then::Screenshot(None));
    assert_eq!(
        then(json!({"then": "screenshot", "then_region": [0, 295, 430, 460]})).unwrap(),
        Then::Screenshot(Some((0.0, 295.0, 430.0, 460.0)))
    );
    assert!(then(json!({"then": "screenshot", "then_region": [0, 1, 2]})).is_err());
    assert!(then(json!({"then": "screenshot", "then_region": [0, 1, 0, 5]})).is_err());
    assert!(then(json!({"then": "video"})).is_err());
    assert_eq!(parse_then(&args(json!({"then": "screenshot", "then_settle": 5}))).unwrap().settle_ms, 5000);
    assert!(parse_then(&args(json!({"then_settle": 30}))).is_err());
}

/// #158: an argument the tool doesn't take is refused, not dropped (a wait for disappearance ran as a wait for
/// appearance and answered at once)
#[test]
fn unknown_arguments_are_refused() {
    // an argument from another version (here: misspelt) is refused and the tool's own are listed
    let e = check_args("android_wait_for", &args(json!({"text": "飞行模式", "until": "disappeared"})), &[], true)
        .unwrap_err();
    assert!(e.contains("until") && e.contains("state") && e.contains("timeout"), "{e}");
    assert!(check_args("android_wait_for", &args(json!({"text": "x", "state": "disappeared"})), &[], true).is_ok());
    assert!(check_args("android_type_text", &args(json!({"text": "", "replace": true})), &[], true).is_ok());
    // misspelt
    assert!(check_args("android_type_text", &args(json!({"text": "a", "sumbit": true})), &[], true).is_err());
    // every documented argument, then on an action, null for a default
    assert!(
        check_args(
            "android_type_text",
            &args(json!({"text": "a", "submit": true, "then": "elements",
        "then_filter": "x", "then_settle": 1})),
            &[],
            true
        )
        .is_ok()
    );
    assert!(check_args("android_list_elements", &args(json!({"limit": null})), &[], true).is_ok());
    // then only where the schema lists it
    assert!(check_args("android_screenshot", &args(json!({"then": "elements"})), &[], true).is_err());
    assert!(check_args("android_status", &args(json!({})), &[], true).is_ok());
    assert!(check_args("android_batch", &args(json!({"steps": [], "then": "screenshot"})), &[], true).is_ok());
    // developer tools and the confirm tool have their own; a tool this server doesn't know is left alone
    assert!(check_args("android_web_eval", &args(json!({"expression": "1", "timeout": 2})), &[], true).is_ok());
    assert!(check_args(task::CONFIRM_TOOL, &args(json!({"action": "a", "detail": "b", "x": 1})), &[], false).is_err());
    assert!(check_args("no_such_tool", &args(json!({"x": 1})), &[], true).is_ok());
}

#[test]
fn batch_steps_refuse_unknown_arguments() {
    let bad = |step: Value| batch_steps(&args(json!({"steps": [step]}))).unwrap_err();
    let e = bad(json!({"tool": "android_wait_for", "text": "x", "until": "disappeared"}));
    assert!(e.contains("step 1") && e.contains("until"), "{e}");
    // a step's then would be ignored (the batch's then applies): refused, not dropped
    assert!(bad(json!({"tool": "android_tap", "x": 1, "y": 2, "then": "elements"})).contains("then"));
    assert!(bad(json!({"tool": "wait", "seconds": 1, "secs": 2})).contains("secs"));
}

#[test]
fn element_lists_declare_their_output_schema() {
    let tools = standard_tools();
    let declared: Vec<_> = tools.iter().filter(|t| t.output_schema.is_some()).map(|t| &*t.name).collect();
    assert_eq!(declared, ["android_list_elements"]);
    let schema = tools.iter().find(|t| t.name == "android_list_elements").and_then(|t| t.output_schema.clone());
    assert_eq!(schema.unwrap()["required"], json!(["elements"]));
}

#[test]
fn batch_steps_are_checked_before_anything_runs() {
    let steps = batch_steps(&args(json!({"steps": [
        {"tool": "android_tap_element", "text": "One"},
        {"tool": "wait", "seconds": 0.5},
        {"tool": "android_tap", "x": 1, "y": 2},
        {"tool": "android_wait_for", "text": "完成", "timeout": 3}
    ]})))
    .unwrap();
    assert_eq!(steps.len(), 4);
    assert_eq!(steps[1], Step::Wait(std::time::Duration::from_millis(500)));
    assert_eq!(
        steps[3],
        Step::Request {
            tool: "android_wait_for".into(),
            req: Request::WaitFor {
                text: "完成".into(),
                timeout_ms: 3000,
                selector: protocol::ElementSelector::default()
            }
        }
    );
    // step 2 is wrong: no step runs, and the answer says which one
    let e = batch_steps(&args(
        json!({"steps": [{"tool": "android_tap", "x": 1, "y": 2}, {"tool": "android_tap", "x": 1}]}),
    ))
    .unwrap_err();
    assert!(e.contains("step 2"), "{e}");
    // tools that look, unknown tools and a batch in a batch are all refused
    for bad in ["android_screenshot", "android_batch", "rm"] {
        assert!(batch_steps(&args(json!({"steps": [{"tool": bad}]}))).is_err(), "{bad}");
    }
    assert!(batch_steps(&args(json!({"steps": [{"tool": "wait", "seconds": 9}]}))).is_err());
    assert!(batch_steps(&args(json!({"steps": []}))).is_err());
    let many: Vec<Value> = (0..21).map(|_| json!({"tool": "wait", "seconds": 0})).collect();
    assert!(batch_steps(&args(json!({"steps": many}))).is_err());
}

#[test]
fn reuse_elements_only_affects_tap_element_steps() {
    let steps = |reuse: bool| {
        batch_steps(&args(json!({"reuse_elements": reuse, "steps": [
            {"tool": "android_tap_element", "text": "One"},
            {"tool": "android_tap", "x": 1, "y": 2}
        ]})))
        .unwrap()
    };
    assert_eq!(
        steps(true)[0],
        Step::Request {
            tool: "android_tap_element".into(),
            req: Request::TapElement {
                text: "One".into(),
                index: 0,
                max_age_ms: BATCH_REUSE_MS,
                scroll: None,
                selector: protocol::ElementSelector::default(),
            }
        }
    );
    assert!(matches!(&steps(false)[0], Step::Request { req: Request::TapElement { max_age_ms: 0, .. }, .. }));
    assert_eq!(steps(true)[1], steps(false)[1]);
}

#[test]
fn missed_tap_is_read_from_outcome() {
    let missed = protocol::Outcome { tapped_nothing: true, ..Default::default() };
    assert!(tap_missed(Some(&missed)));
    assert!(!tap_missed(Some(&protocol::Outcome::default())));
    assert!(!tap_missed(None));
}

#[test]
fn wait_for_timeout_is_bounded() {
    assert_eq!(
        to_request("android_wait_for", &args(json!({"text": "x"}))).unwrap(),
        Request::WaitFor { text: "x".into(), timeout_ms: 5000, selector: protocol::ElementSelector::default() }
    );
    assert_eq!(
        to_request("android_wait_for", &args(json!({"text": "", "id": "spinner", "state": "disappeared"}))).unwrap(),
        Request::WaitForDisappearance {
            text: String::new(),
            timeout_ms: 5000,
            selector: protocol::ElementSelector { id: Some("spinner".into()), ..Default::default() },
        }
    );
    assert!(to_request("android_wait_for", &args(json!({"text": "x", "timeout": 60}))).is_err());
}

#[test]
fn text_replacement_is_forwarded_only_when_requested() {
    let changed = to_request("android_type_text", &args(json!({"text": "蓝牙", "replace": true}))).unwrap();
    assert_eq!(serde_json::to_value(changed).unwrap()["op"], "replace_text");
    let default = to_request("android_type_text", &args(json!({"text": "蓝牙"}))).unwrap();
    assert_eq!(serde_json::to_value(default).unwrap()["op"], "type_text");
}

#[test]
fn wait_for_accepts_disappeared_and_rejects_unknown_state() {
    let req = to_request("android_wait_for", &args(json!({"text": "设置", "state": "disappeared"}))).unwrap();
    assert_eq!(serde_json::to_value(req).unwrap()["op"], "wait_for_disappearance");
    assert!(to_request("android_wait_for", &args(json!({"text": "设置", "state": "any"}))).is_err());
}

#[test]
fn element_limit_is_reported_in_structured_content() {
    let reply: Response = serde_json::from_value(json!({
        "kind": "text", "text": "one element, 16 more",
        "data": {
            "type": "elements",
            "elements": [{"type":"Button","label":"设置","x":16,"y":16,"width":44,"height":44}],
            "matched_count": 17, "truncated": true
        }
    }))
    .unwrap();
    let result = serde_json::to_value(to_result(reply)).unwrap();
    assert_eq!(result["structuredContent"]["elements"].as_array().unwrap().len(), 1);
    assert_eq!(result["structuredContent"]["matched_count"], 17);
    assert_eq!(result["structuredContent"]["truncated"], true);
}

#[test]
fn wrong_typed_parameters_are_errors_not_defaults() {
    let args = |v: Value| v.as_object().unwrap().clone();
    assert!(to_request("android_tap_element", &args(json!({"text": "设置", "index": -1}))).is_err());
    assert!(to_request("android_list_elements", &args(json!({"limit": 1.5}))).is_err());
    assert!(to_request("android_swipe", &args(json!({"from_x": 1, "from_y": 2, "to_x": "x", "to_y": 4}))).is_err());
    // 写成字符串的数字照收（toolkit 的 pydantic 也收）
    assert_eq!(
        to_request("android_tap_element", &args(json!({"text": "设置", "index": "2"}))).unwrap(),
        Request::TapElement {
            text: "设置".into(),
            index: 2,
            max_age_ms: 0,
            scroll: None,
            selector: protocol::ElementSelector::default(),
        }
    );
    assert_eq!(
        to_request("android_list_elements", &args(json!({"limit": null}))).unwrap(),
        Request::ListElements {
            filter: String::new(),
            limit: 150,
            max_age_ms: 0,
            keep_locked: false,
            full_text: false
        }
    );
}

#[test]
fn screenshot_region_needs_all_four() {
    assert_eq!(to_request("android_screenshot", &Map::new()).unwrap(), Request::Screenshot { region: None });
    assert_eq!(
        to_request("android_screenshot", &args(json!({"x": 0, "y": 55, "width": 430, "height": 40}))).unwrap(),
        Request::Screenshot { region: Some((0.0, 55.0, 430.0, 40.0)) }
    );
    assert_eq!(
        to_request("android_screenshot", &args(json!({"x": 10, "y": 10}))).unwrap_err(),
        "a zoom region needs all of x, y, width and height"
    );
}

/// 回归用例 #17：预期内的错误要作为工具错误、带可读文字返回
#[test]
fn errors_become_tool_errors_with_text() {
    let r = to_result(Response::error("button 只能是 home / back / recents / lock / volume_up / volume_down / enter"));
    assert_eq!(r.is_error, Some(true));
    assert!(matches!(&r.content[0], ContentBlock::Text(t) if t.text.contains("button 只能是")));
    let img = to_result(Response::Image { jpeg_base64: "AAAA".into(), caption: "430x932 点".into(), geometry: None });
    assert_eq!(img.content.len(), 2);
    assert!(img.structured_content.is_none());
    let with_geo = to_result(Response::Image {
        jpeg_base64: "AAAA".into(),
        caption: "430x932 点".into(),
        geometry: Some(protocol::ImageGeometry {
            width: 430,
            height: 932,
            point_width: 430.0,
            point_height: 932.0,
            region: protocol::ImageRegion { x: 0.0, y: 0.0, width: 430.0, height: 932.0 },
            coordinate_scale: 1.0,
        }),
    });
    let sc = with_geo.structured_content.unwrap();
    assert_eq!(sc["type"], "screenshot");
    assert_eq!(sc["point_width"], 430.0);
    assert_eq!(sc["coordinate_scale"], 1.0);
    assert!(to_request("android_nope", &Map::new()).is_err());
}

/// A fake daemon on `socket`: answers the snapshot with one naming phone-A, and each reply in turn to the request that
/// follows. Returns the requests it got besides the snapshots
async fn fake_daemon(socket: &std::path::Path, replies: Vec<Response>) -> Vec<Value> {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    let listener = tokio::net::UnixListener::bind(socket).unwrap();
    let mut seen = Vec::new();
    for reply in replies {
        loop {
            let (mut peer, _) = listener.accept().await.unwrap();
            let mut line = String::new();
            BufReader::new(&mut peer).read_line(&mut line).await.unwrap();
            let request: Value = serde_json::from_str(&line).unwrap();
            if request["op"] == "daemon" {
                let snapshot = Response::text(r#"{"device":{"serial":"phone-A"}}"#);
                peer.write_all(format!("{}\n", json!(snapshot)).as_bytes()).await.unwrap();
                continue;
            }
            seen.push(request);
            peer.write_all(format!("{}\n", json!(reply)).as_bytes()).await.unwrap();
            break;
        }
    }
    seen
}

fn text_of(result: &CallToolResult) -> String {
    match &result.content[0] {
        ContentBlock::Text(t) => t.text.clone(),
        other => panic!("not text: {other:?}"),
    }
}

async fn call_on(server: &McpServer, name: &str, args: Value) -> CallToolResult {
    let req = CallToolRequestParams::new(name.to_owned()).with_arguments(args.as_object().unwrap().clone());
    let CallToolResponse::Complete(result) = server.call_tool_inner(req).await.unwrap() else { panic!() };
    result
}

fn geometry() -> protocol::ImageGeometry {
    protocol::ImageGeometry {
        width: 430,
        height: 932,
        point_width: 430.0,
        point_height: 932.0,
        region: protocol::ImageRegion { x: 0.0, y: 0.0, width: 430.0, height: 932.0 },
        coordinate_scale: 1.0,
    }
}

/// A client that shows structuredContent instead of the text blocks still gets the batch's per-step lines and the
/// notes of each step
#[tokio::test]
async fn a_batch_with_a_screenshot_carries_its_text_in_the_structured_content() {
    let socket = PathBuf::from(format!("/tmp/actl-batch-message-{}.sock", std::process::id()));
    let server = McpServer { socket: socket.clone(), task: false, lease: None };
    let note = "Typed 8 characters into “Email” (TextField) (field contents could not be verified; inspect the screen)";
    let replies = vec![
        Response::text("Tapped"),
        Response::text(note),
        Response::text("Settled"),
        Response::Image { jpeg_base64: "AAAA".into(), caption: "430x932".into(), geometry: Some(geometry()) },
    ];
    let steps = json!([
        {"tool": "android_tap", "x": 1, "y": 2},
        {"tool": "android_type_text", "text": "x", "field": "email"}
    ]);
    let (seen, result) = tokio::time::timeout(Duration::from_secs(4), async {
        tokio::join!(
            fake_daemon(&socket, replies),
            call_on(&server, "android_batch", json!({"steps": steps, "then": "screenshot"}))
        )
    })
    .await
    .unwrap();
    std::fs::remove_file(socket).unwrap();
    let ops: Vec<_> = seen.iter().map(|r| r["op"].as_str().unwrap().to_owned()).collect();
    assert_eq!(ops, ["tap", "type_text_into", "settle", "screenshot"]);
    assert_eq!(seen[1]["field"], "email", "the step's field reaches the daemon");
    let data = result.structured_content.clone().unwrap();
    assert!(data["screenshot"].is_object(), "{data}");
    let message = data["message"].as_str().unwrap();
    assert_eq!(message, text_of(&result));
    assert!(message.contains("1. android_tap → Tapped"), "{message}");
    assert!(message.contains(&format!("2. android_type_text → {note}")), "{message}");
}

/// An action's structured content names the field the text went into, and carries the notes; with then=elements the
/// element listing stays out of `message`
#[tokio::test]
async fn typing_reports_its_target_and_message_without_the_element_listing() {
    let socket = PathBuf::from(format!("/tmp/actl-type-target-{}.sock", std::process::id()));
    let server = McpServer { socket: socket.clone(), task: false, lease: None };
    let target =
        protocol::FieldTarget { kind: "TextField".into(), label: "Email".into(), id: "com.app:id/email".into() };
    let outcome =
        protocol::Outcome { field_verified: Some(false), target: Some(Box::new(target)), ..Default::default() };
    let listing = protocol::Data::Elements {
        elements: vec![],
        matched_count: Some(1),
        truncated: None,
        incomplete: None,
        incomplete_reason: None,
    };
    let replies = vec![
        Response::text_with("Typed 8 characters into “Email” (TextField)", outcome),
        Response::text("Settled"),
        Response::text_data("TextField \"Email\" @(1,2) 3x4", Default::default(), Some(listing)),
    ];
    let args = json!({"text": "x", "field": "Email", "then": "elements"});
    let (seen, result) = tokio::time::timeout(Duration::from_secs(4), async {
        tokio::join!(fake_daemon(&socket, replies), call_on(&server, "android_type_text", args))
    })
    .await
    .unwrap();
    std::fs::remove_file(socket).unwrap();
    assert_eq!(seen[0]["op"], "type_text_into");
    assert_eq!(seen[0]["field"], "Email");
    let data = result.structured_content.clone().unwrap();
    assert_eq!(data["readback"]["field"], "unverified");
    assert_eq!(data["readback"]["target"], json!({"kind": "TextField", "label": "Email", "id": "com.app:id/email"}));
    let message = data["message"].as_str().unwrap();
    assert!(message.starts_with("Typed 8 characters into “Email” (TextField)"), "{message}");
    assert!(message.contains("Settled"), "{message}");
    assert!(!message.contains("@(1,2)"), "the listing is in elements, not in message: {message}");
    assert!(text_of(&result).contains("@(1,2)"), "the text block keeps the listing");
}

#[test]
fn every_result_with_structured_content_carries_its_message() {
    let listed = Response::text_data(
        "TextField \"x\" @(1,2) 3x4",
        Default::default(),
        Some(protocol::Data::Elements {
            elements: vec![],
            matched_count: None,
            truncated: None,
            incomplete: None,
            incomplete_reason: None,
        }),
    );
    assert_eq!(to_result(listed).structured_content.unwrap()["message"], "TextField \"x\" @(1,2) 3x4");
    let shot =
        to_result(Response::Image { jpeg_base64: "A".into(), caption: "430x932".into(), geometry: Some(geometry()) });
    assert_eq!(shot.structured_content.unwrap()["message"], "430x932");
    let failed = input_error("nope", "android_tap", Delivery::NotSent, Some(FailureStage::Preflight));
    assert_eq!(failed.structured_content.unwrap()["message"], "nope");
    // no structured content today, none added
    assert!(to_result(Response::text("Tapped")).structured_content.is_none());
    let schema = elements_output_schema();
    assert!(schema["properties"]["message"].is_object());
    assert!(schema["properties"]["readback"]["properties"]["target"].is_object());
}

/// `field` reaches the request on both paths and in batch steps, an empty one is no field, and a misspelt name is
/// refused before anything is sent
#[test]
fn field_reaches_the_request_and_a_misspelt_one_is_refused() {
    let typed = |v: Value| to_request("android_type_text", &args(v)).unwrap();
    assert_eq!(
        typed(json!({"text": "x", "field": "password"})),
        Request::TypeTextInto { text: "x".into(), submit: false, field: "password".into() }
    );
    assert_eq!(
        typed(json!({"text": "x", "field": "Email", "replace": true, "submit": true})),
        Request::ReplaceTextIn { text: "x".into(), submit: true, field: "Email".into() }
    );
    assert_eq!(typed(json!({"text": "x", "field": ""})), Request::TypeText { text: "x".into(), submit: false });
    assert!(to_request("android_type_text", &args(json!({"text": "x", "field": 3}))).is_err());
    let short = to_request("android_type_text", &args(json!({"text": "x", "field": "pw"}))).unwrap_err();
    assert!(short.contains('3'), "{short}");
    assert!(batch_steps(&args(json!({"steps": [{"tool": "android_type_text", "text": "x", "field": "pw"}]}))).is_err());
    assert!(check_args("android_type_text", &args(json!({"text": "x", "field": "a"})), &[], true).is_ok());
    let e = check_args("android_type_text", &args(json!({"text": "x", "feild": "a"})), &[], true).unwrap_err();
    assert!(e.contains("feild") && e.contains("field"), "{e}");
    let step = |extra: Value| {
        let mut s = json!({"tool": "android_type_text", "text": "x"});
        s.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        batch_steps(&args(json!({"steps": [s]})))
    };
    let ok = step(json!({"field": "password"})).unwrap();
    assert!(matches!(&ok[0], Step::Request { req: Request::TypeTextInto { field, .. }, .. } if field == "password"));
    assert!(step(json!({"feild": "password"})).is_err());
}

/// `full_text` is passed on, off by default, and a misspelling is refused
#[test]
fn full_text_reaches_the_request() {
    let list = |v: Value| to_request("android_list_elements", &args(v)).unwrap();
    assert!(matches!(list(json!({})), Request::ListElements { full_text: false, .. }));
    assert!(matches!(list(json!({"full_text": true})), Request::ListElements { full_text: true, .. }));
    assert!(to_request("android_list_elements", &args(json!({"full_text": "maybe"}))).is_err());
    assert!(check_args("android_list_elements", &args(json!({"fulltext": true})), &[], true).is_err());
    let tool = tools().into_iter().find(|t| t.name == "android_list_elements").unwrap();
    assert!(tool.input_schema["properties"]["full_text"].is_object());
}

/// An unplugged phone is said so, in terms of the cable and the device list
#[test]
fn a_missing_device_message_says_nothing_was_sent() {
    actl_l10n::with_lang(actl_l10n::Lang::En, || {
        for state in [Some("absent"), Some("needs_selection"), Some("ready"), None] {
            let m = no_device_message(state);
            assert!(m.contains("nothing was sent") && m.contains("android_list_devices"), "{m}");
            assert!(!m.contains("Cannot identify"), "{m}");
        }
        assert!(no_device_message(Some("absent")).contains("cable"));
        assert!(no_device_message(Some("needs_selection")).contains("android_select_device"));
    });
}

/// A daemon from before the `field` check answers the new operation with a parse error: that becomes a clear
/// message, with nothing typed
#[tokio::test]
async fn an_older_daemon_refusing_guarded_typing_is_explained() {
    let socket = PathBuf::from(format!("/tmp/actl-older-daemon-{}.sock", std::process::id()));
    let server = McpServer { socket: socket.clone(), task: false, lease: None };
    let reply = Response::error("malformed request: unknown variant `type_text_into`, expected one of `status`, `tap`");
    let (seen, result) = tokio::time::timeout(Duration::from_secs(4), async {
        tokio::join!(
            fake_daemon(&socket, vec![reply]),
            call_on(&server, "android_type_text", json!({"text": "secret", "field": "password"}))
        )
    })
    .await
    .unwrap();
    std::fs::remove_file(socket).unwrap();
    assert_eq!(seen[0]["op"], "type_text_into");
    assert_eq!(result.is_error, Some(true));
    let data = result.structured_content.clone().unwrap();
    assert_eq!(data["delivery"], "not_sent");
    assert_eq!(data["stage"], "preflight");
    let text = text_of(&result);
    assert!(text.contains(&older_daemon_message()), "{text}");
    assert!(!text.contains("malformed"), "{text}");
    actl_l10n::with_lang(actl_l10n::Lang::En, || {
        let m = older_daemon_message();
        assert!(m.contains("older than this binary") && m.contains("nothing was typed"), "{m}");
        assert!(m.contains("android-control service restart"), "{m}");
    });
}

/// A step refused before typing stops the batch at that step; the steps after it are never sent
#[tokio::test]
async fn a_field_mismatch_stops_the_batch_at_that_step() {
    let socket = PathBuf::from(format!("/tmp/actl-batch-stop-{}.sock", std::process::id()));
    let server = McpServer { socket: socket.clone(), task: false, lease: None };
    let refused = Response::error("The focused field is “Email” (TextField), not “password”; nothing typed")
        .with_failure(Delivery::NotSent, FailureStage::Preflight);
    let replies = vec![Response::text("Tapped"), refused, Response::text("Settled")];
    let steps = json!([
        {"tool": "android_tap", "x": 1, "y": 2},
        {"tool": "android_type_text", "text": "secret", "field": "password"},
        {"tool": "android_press_button", "button": "enter"}
    ]);
    // the third reply is for the alert check the batch makes after an error; no press_button may be sent
    let (seen, result) = tokio::time::timeout(Duration::from_secs(4), async {
        tokio::join!(fake_daemon(&socket, replies), call_on(&server, "android_batch", json!({"steps": steps})))
    })
    .await
    .unwrap();
    std::fs::remove_file(socket).unwrap();
    let ops: Vec<_> = seen.iter().map(|r| r["op"].as_str().unwrap().to_owned()).collect();
    assert_eq!(ops, ["tap", "type_text_into", "alert_check"], "no step after the refused one is sent");
    assert_eq!(result.is_error, Some(true));
    let text = text_of(&result);
    assert!(text.contains("2. android_type_text"), "{text}");
    assert!(text.contains("nothing typed"), "{text}");
    assert!(!text.contains("press_button"), "{text}");
}

/// A `field` of only spaces is refused, not taken as "no field": the caller asked for a check
#[test]
fn a_blank_field_is_refused_not_ignored() {
    assert!(to_request("android_type_text", &args(json!({"text": "a", "field": "   "}))).is_err());
    assert!(to_request("android_type_text", &args(json!({"text": "a", "field": ""}))).is_ok());
}

#[test]
fn dev_tools_are_listed_only_when_switched_on() {
    let off: Vec<_> = tools_with(false).iter().map(|t| t.name.to_string()).collect();
    for n in ["android_record_start", "android_record_stop", "android_set_permission"] {
        assert!(DEV_TOOLS.contains(&n) && !off.contains(&n.to_owned()), "{n}");
        assert!(tools_with(true).iter().any(|t| t.name == n), "{n}");
        assert!(!BATCH_TOOLS.contains(&n), "{n} is not a batch step");
    }
    assert!(BATCH_TOOLS.contains(&"android_wait_for_device"));
}

#[test]
fn wait_for_device_takes_one_to_six_hundred_seconds() {
    let req = |v: Value| to_request("android_wait_for_device", &args(v));
    assert_eq!(req(json!({})).unwrap(), Request::WaitForDevice { timeout_ms: 60_000 });
    assert_eq!(req(json!({"timeout": 1})).unwrap(), Request::WaitForDevice { timeout_ms: 1000 });
    assert_eq!(req(json!({"timeout": 600})).unwrap(), Request::WaitForDevice { timeout_ms: 600_000 });
    for bad in [json!({"timeout": 0}), json!({"timeout": 601}), json!({"timeout": -3}), json!({"timeout": "soon"})] {
        assert!(req(bad.clone()).is_err(), "{bad}");
    }
    assert!(
        check_args("android_wait_for_device", &args(json!({"timeout": 5, "then": "screenshot"})), &[], true).is_err()
    );
    // it may be a batch step, and its bounds are checked before any step runs
    assert!(batch_steps(&args(json!({"steps": [{"tool": "android_wait_for_device", "timeout": 20}]}))).is_ok());
    assert!(batch_steps(&args(json!({"steps": [{"tool": "android_tap", "x": 1, "y": 1}, {"tool": "android_wait_for_device", "timeout": 9999}]}))).is_err());
}

#[test]
fn record_start_bounds_and_size_pattern() {
    let req = |v: Value| to_request("android_record_start", &args(v));
    assert_eq!(req(json!({})).unwrap(), Request::RecordStart { max_seconds: 180, bit_rate_mbps: 8, size: None });
    assert_eq!(
        req(json!({"max_seconds": 5, "bit_rate_mbps": 20, "size": "720x1280"})).unwrap(),
        Request::RecordStart { max_seconds: 5, bit_rate_mbps: 20, size: Some("720x1280".into()) }
    );
    assert!(req(json!({"max_seconds": 1800, "bit_rate_mbps": 1})).is_ok());
    for bad in [
        json!({"max_seconds": 4}),
        json!({"max_seconds": 1801}),
        json!({"max_seconds": 10.5}),
        json!({"max_seconds": -1}),
        json!({"bit_rate_mbps": 0}),
        json!({"bit_rate_mbps": 21}),
        json!({"size": "720x1280; reboot"}),
        json!({"size": "$(id)x100"}),
        json!({"size": "720"}),
        json!({"size": "0x0"}),
        json!({"size": "720x1280x2"}),
        json!({"size": "+720x1280"}),
        json!({"size": "720x1280\nreboot"}),
        json!({"size": "99999x100"}),
    ] {
        assert!(req(bad.clone()).is_err(), "{bad}");
    }
}

#[test]
fn record_stop_path_must_be_an_absolute_directory() {
    let req = |v: Value| to_request("android_record_stop", &args(v));
    assert_eq!(req(json!({})).unwrap(), Request::RecordStop { path: None });
    assert_eq!(req(json!({"path": "/tmp/rec"})).unwrap(), Request::RecordStop { path: Some("/tmp/rec".into()) });
    for bad in ["rec", "~/rec", "/tmp/../etc", "/tmp/a\nb", "/tmp/a\0b"] {
        assert!(req(json!({"path": bad})).is_err(), "{bad:?}");
    }
    // text with shell syntax is only ever a directory name on this machine, never part of a command
    assert!(req(json!({"path": "/tmp/x; rm -rf /"})).is_ok());
}

#[test]
fn set_permission_pattern_and_injection() {
    let req = |v: Value| to_request("android_set_permission", &args(v));
    let ok = req(json!({"app": "Settings", "permission": "POST_NOTIFICATIONS", "state": "grant"})).unwrap();
    assert_eq!(
        ok,
        Request::SetPermission {
            app: "Settings".into(),
            permission: "POST_NOTIFICATIONS".into(),
            state: protocol::PermissionState::Grant
        }
    );
    assert!(req(json!({"app": "x", "permission": "android.permission.CAMERA", "state": "revoke"})).is_ok());
    assert_eq!(protocol::normalize_permission("POST_NOTIFICATIONS").unwrap(), "android.permission.POST_NOTIFICATIONS");
    assert_eq!(protocol::normalize_permission("com.example.PERM").unwrap(), "com.example.PERM");
    for bad in [
        "x; rm -rf /",
        "a b",
        "$(reboot)",
        "`id`",
        "a|b",
        "a&b",
        "a'b",
        "a\"b",
        "",
        " ",
        ".",
        "a..b",
        "é",
        "a\nb",
        "-x",
    ] {
        let r = req(json!({"app": "x", "permission": bad, "state": "grant"}));
        // "-x" is letters and a dash: refused as well
        assert!(r.is_err(), "{bad:?}");
    }
    assert!(req(json!({"app": "x", "permission": "CAMERA", "state": "allow"})).is_err());
    assert!(req(json!({"app": "x", "permission": "CAMERA"})).is_err());
    // the app is only ever a name to resolve (the daemon takes a package or a listed name), whatever it holds
    assert!(req(json!({"app": "x; rm -rf /", "permission": "CAMERA", "state": "grant"})).is_ok());
}

/// The new requests reach the daemon with the fields the tools were given
#[tokio::test]
async fn new_tools_send_their_requests_to_the_daemon() {
    let socket = PathBuf::from(format!("/tmp/actl-new-tools-{}.sock", std::process::id()));
    let server = McpServer { socket: socket.clone(), task: false, lease: None };
    let replies = vec![
        Response::text("The phone is ready"),
        Response::text("Granted"),
        Response::text("Recording started"),
        Response::text("Stopped"),
    ];
    let (seen, results) = tokio::time::timeout(Duration::from_secs(6), async {
        tokio::join!(fake_daemon(&socket, replies), async {
            let mut out = Vec::new();
            out.push(call_on(&server, "android_wait_for_device", json!({"timeout": 5})).await);
            // the developer tools' requests as the tools build them (the switch is the environment's, not touched here)
            for (name, a) in [
                ("android_set_permission", json!({"app": "Notes", "permission": "CAMERA", "state": "revoke"})),
                ("android_record_start", json!({"max_seconds": 60, "size": "720x1280"})),
                ("android_record_stop", json!({"path": "/tmp/recs"})),
            ] {
                let req = to_request(name, &args(a)).unwrap();
                out.push(to_result(server.call(&req).await));
            }
            out
        })
    })
    .await
    .unwrap();
    std::fs::remove_file(socket).unwrap();
    assert_eq!(
        seen[0],
        json!({"op": "wait_for_device", "timeout_ms": 5000, "cancel_on_close": true, "lang": seen[0]["lang"]})
    );
    assert_eq!(seen[1]["op"], "set_permission");
    assert_eq!(
        (seen[1]["app"].as_str(), seen[1]["permission"].as_str(), seen[1]["state"].as_str()),
        (Some("Notes"), Some("CAMERA"), Some("revoke"))
    );
    assert_eq!(seen[2]["op"], "record_start");
    assert_eq!(
        (seen[2]["max_seconds"].as_u64(), seen[2]["bit_rate_mbps"].as_u64(), seen[2]["size"].as_str()),
        (Some(60), Some(8), Some("720x1280"))
    );
    assert_eq!((seen[3]["op"].as_str(), seen[3]["path"].as_str()), (Some("record_stop"), Some("/tmp/recs")));
    assert!(results.iter().all(|r| r.is_error != Some(true)), "{results:?}");
}

/// Without the switch the three developer tools are refused, and nothing is sent
#[tokio::test]
async fn dev_tools_refuse_without_the_switch() {
    if dev_tools_enabled() {
        return;
    }
    let server = McpServer { socket: PathBuf::from("/tmp/actl-no-such.sock"), task: false, lease: None };
    for (name, a) in [
        ("android_record_start", json!({})),
        ("android_record_stop", json!({})),
        ("android_set_permission", json!({"app": "x", "permission": "CAMERA", "state": "grant"})),
    ] {
        let r = call_on(&server, name, a).await;
        assert_eq!(r.is_error, Some(true), "{name}");
        assert!(text_of(&r).contains("ANDROID_CONTROL_DEV_TOOLS=1"), "{name}");
    }
}

#[test]
fn an_older_daemon_is_explained_for_the_new_tools() {
    let wait = Request::WaitForDevice { timeout_ms: 5000 };
    assert!(refused_as_unknown(&wait, "malformed request: unknown variant `wait_for_device`, expected one of"));
    assert!(!refused_as_unknown(&wait, "something else"));
    actl_l10n::with_lang(actl_l10n::Lang::En, || {
        assert!(older_daemon_message_for(&wait).contains("doesn't know this tool"));
    });
}
