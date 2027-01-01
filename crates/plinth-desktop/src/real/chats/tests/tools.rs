//! 工具循环、思考回传与联网搜索：假服务和临时文件夹，没有真实密钥或网络。

use super::super::cmds::{DecideReq, ForgetReq, SaveSearchReq};
use super::super::own::Own;
use super::*;
use plinth_chatstore::{ReasoningField, ToolStatus, ToolsChoice};
use plinth_runtime::secrets::SecretStore;

const SEARCH_KEY: &str = "BSA-made-up-search-key-0123456789";

impl Rig {
    async fn create_tools(&self, target: Option<Pick>, search: bool) -> (ConversationId, i64) {
        let c = cmds::create(&self.app, CreateReq { title: "t".into(), target, temporary: false, settings: None, tools: Some(ToolsChoice { search, mcp: vec![] }) })
            .await
            .unwrap();
        (ConversationId(c["id"].as_i64().unwrap()), c["version"].as_i64().unwrap())
    }

    async fn save_search(&self, provider: Option<&str>, key: Option<&str>, clear: bool) -> Result<Value, Coded> {
        cmds::tools_save_search(&self.app, SaveSearchReq { provider: provider.map(Into::into), key: key.map(Into::into), clear }).await
    }

    async fn search_key(&self, provider: &str, key: &str) {
        self.save_search(Some(provider), Some(key), false).await.unwrap();
    }

    fn search_at(&self, base: &str) {
        *self.app.chats.search_base.lock().unwrap() = Some(base.to_string());
    }

    async fn tool_event(&mut self) -> Value {
        loop {
            let (name, v) = self.event().await;
            if name == "chat://tool" {
                return v;
            }
        }
    }

    async fn decide(&self, id: ConversationId, request: &Value, seq: i64, allow: bool, remember: bool) -> Result<Value, Coded> {
        cmds::decide(&self.app, DecideReq { id, request: request["request"].as_str().unwrap().into(), seq, allow, remember })
    }
}

async fn allow(rig: &Rig, id: ConversationId, t: &Value, seq: i64, remember: bool) {
    rig.decide(id, t, seq, true, remember).await.unwrap();
}

/// A data line of a stream with a delta and optional finish reason and usage.
async fn delta(conn: &mut Conn, delta: Value) {
    conn.raw(&format!("data: {}\n\n", json!({ "choices": [{ "delta": delta }] }))).await;
}

async fn finish(conn: &mut Conn, reason: &str, usage: Option<Value>) {
    let mut v = json!({ "choices": [{ "delta": {}, "finish_reason": reason }] });
    if let Some(usage) = usage {
        v["usage"] = usage;
    }
    conn.raw(&format!("data: {v}\n\n")).await;
    conn.raw("data: [DONE]\n\n").await;
}

fn brave_ok() -> String {
    json!({ "web": { "results": [{ "title": "标题一", "url": "https://example.com/1", "description": "摘要一" }] } }).to_string()
}

#[tokio::test]
async fn a_tool_round_confirms_runs_search_and_returns_the_result_to_the_model() {
    let (mut rig, model, search) = (rig(), Server::new().await, Server::new().await);
    rig.use_service(format!("http://{}", model.addr));
    rig.search_key("brave", SEARCH_KEY).await;
    rig.search_at(&format!("http://{}", search.addr));
    let (id, version) = rig.create_tools(pick(None), true).await;
    let t = rig.send(id, None, version, "今天有什么新闻").await;
    let mut conn = model.next().await;
    assert_eq!(conn.body["tools"][0]["function"]["name"], "web_search");
    assert_eq!(conn.body["tools"][0]["type"], "function");
    assert!(conn.body.get("tool_choice").is_none());
    assert_eq!(conn.body["messages"], json!([{ "role": "user", "content": "今天有什么新闻" }]));
    conn.begin().await;
    delta(&mut conn, json!({ "reasoning_content": "先搜索", "content": "我先查一下。" })).await;
    // 分片的 id、name、arguments 都要拼接；重复结尾的分片不能被当成重复值丢掉
    for part in [
        json!({"index": 0, "id": "call_1", "type": "function", "function": {"name": "web_", "arguments": "{\"qu"}}),
        json!({"index": 0, "id": "1", "function": {"name": "search", "arguments": "ery\":\"今日 新闻\"}"}}),
    ] {
        delta(&mut conn, json!({ "tool_calls": [part] })).await;
    }
    finish(&mut conn, "tool_calls", Some(json!({ "prompt_tokens": 10, "completion_tokens": 3 }))).await;

    let ev = rig.tool_event().await;
    assert_eq!((&ev["conversation"], &ev["reply"]), (&json!(id.0), &t["reply"]));
    let call = &ev["call"];
    assert_eq!((&call["seq"], &call["round"], &call["status"]), (&json!(0), &json!(0), &json!("awaiting")));
    assert_eq!((&call["call_id"], &call["server"], &call["tool"], &call["function_name"]), (&json!("call_11"), &json!("search"), &json!("web_search"), &json!("web_search")));
    assert_eq!(call["arguments"], "{\"query\":\"今日 新闻\"}");
    assert_eq!(call["result"], Value::Null);
    assert_eq!(call["is_error"], false);
    assert_eq!(call["at"], "我先查一下。".encode_utf16().count() as i64);
    assert!(call.get("extra").is_none(), "extra 不下发页面");

    allow(&rig, id, &t, 0, false).await;
    let running = rig.tool_event().await;
    assert_eq!((&running["call"]["status"], &running["call"]["seq"]), (&json!("running"), &json!(0)));

    let sc = search.next().await;
    let lower = sc.head.to_ascii_lowercase();
    assert!(sc.head.starts_with("GET /res/v1/web/search?"), "{}", sc.head);
    assert!(lower.contains(&format!("x-subscription-token: {}", SEARCH_KEY.to_ascii_lowercase())), "{}", sc.head);
    assert!(sc.head.contains("count=10"));
    assert!(!sc.head.contains("今天有什么新闻"), "只发搜索词，不发对话");
    sc.answer("200 OK", &brave_ok()).await;

    let done_tool = rig.tool_event().await;
    assert_eq!((&done_tool["call"]["status"], &done_tool["call"]["is_error"]), (&json!("done"), &json!(false)));
    assert!(done_tool["call"]["ms"].as_i64().is_some());
    let result = done_tool["call"]["result"].as_str().unwrap().to_string();
    assert_eq!(result.trim_end(), "1. 标题一\n   https://example.com/1\n   摘要一");

    // 第二轮请求：每轮一条 assistant + tool 结果，思考原样回传
    let mut conn = model.next().await;
    assert_eq!(conn.body["tools"][0]["function"]["name"], "web_search");
    let messages = conn.body["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 3, "{}/{:?}", messages.len(), conn.body["messages"]);
    assert_eq!((&messages[1]["role"], &messages[1]["content"]), (&json!("assistant"), &json!("我先查一下。")));
    assert_eq!(messages[1]["reasoning_content"], "先搜索");
    let tc = &messages[1]["tool_calls"][0];
    assert_eq!((&tc["id"], &tc["type"], &tc["function"]["name"], &tc["function"]["arguments"]), (&json!("call_11"), &json!("function"), &json!("web_search"), &json!("{\"query\":\"今日 新闻\"}")));
    assert_eq!(messages[2], json!({ "role": "tool", "tool_call_id": "call_11", "content": result }));
    conn.begin().await;
    delta(&mut conn, json!({ "reasoning_content": "整理一下", "content": "根据搜索，有新闻。" })).await;
    finish(&mut conn, "stop", Some(json!({ "prompt_tokens": 20, "completion_tokens": 5 }))).await;
    let done = rig.done(&t["request"]).await;
    assert_eq!(done["status"], "done");
    assert_eq!(done["error"], Value::Null);
    assert_eq!((&done["prompt_tokens"], &done["completion_tokens"], &done["total_tokens"]), (&json!(30), &json!(8), &json!(38)));
    assert_eq!((&done["last_prompt_tokens"], &done["last_total_tokens"]), (&json!(20), &json!(25)), "the last round's counts are beside the sums");
    assert_eq!(done["tokens"], 8);
    assert_eq!(done["decode_tps"], done["tok_s"], "带工具的回复：总生成 token 除以生成时钟");

    let c = cmds::get(&rig.app, id).await.unwrap();
    let reply = &c["messages"][1];
    assert_eq!((&reply["content"], &reply["thinking"], &reply["status"]), (&json!("我先查一下。根据搜索，有新闻。"), &json!("先搜索整理一下"), &json!("done")));
    assert_eq!((&reply["usage"]["prompt_tokens"], &reply["usage"]["total_tokens"]), (&json!(30), &json!(38)), "the reply's figures stay sums over all rounds");
    assert_eq!((&reply["usage"]["last_prompt_tokens"], &reply["usage"]["last_total_tokens"]), (&json!(20), &json!(25)), "the context line uses the last round");
    let tool = &reply["tools"][0];
    assert_eq!((&tool["status"], &tool["is_error"], &tool["result"]), (&json!("done"), &json!(false), &json!(result)));
    assert!(tool.get("extra").is_none());
    assert_eq!(c["tools"], json!({ "search": true, "mcp": [] }));
    assert_eq!(c["grants"], json!([]));

    let store = rig.store().await;
    let reply_id = MessageId(t["reply"].as_i64().unwrap());
    let rounds = store.rounds(id, reply_id).unwrap();
    assert_eq!(rounds.len(), 2);
    assert_eq!((rounds[0].round, rounds[0].at, rounds[0].reasoning.as_str(), rounds[0].reasoning_field), (0, 0, "先搜索", ReasoningField::ReasoningContent));
    assert_eq!((rounds[1].round, rounds[1].at, rounds[1].reasoning.as_str()), (1, "我先查一下。".encode_utf16().count() as i64, "整理一下"));
    // 密钥不进对话库、页面、导出、日志和错误信息
    let get_text = json!(c).to_string();
    let export = cmds::exported(&rig.app, id, Format::Json).await.unwrap().1;
    assert!(!get_text.contains(SEARCH_KEY) && !export.contains(SEARCH_KEY) && !rig.log.lock().unwrap().join("\n").contains(SEARCH_KEY));
    assert!(!rig.on_disk(SEARCH_KEY));
    assert!(!export.contains(SEARCH_KEY));
}

#[tokio::test]
async fn denying_a_call_sends_the_denial_to_the_model_and_continues() {
    let (mut rig, model, search) = (rig(), Server::new().await, Server::new().await);
    rig.use_service(format!("http://{}", model.addr));
    rig.search_key("brave", SEARCH_KEY).await;
    rig.search_at(&format!("http://{}", search.addr));
    let (id, version) = rig.create_tools(pick(None), true).await;
    let t = rig.send(id, None, version, "q").await;
    let mut conn = model.next().await;
    conn.begin().await;
    delta(&mut conn, json!({ "tool_calls": [{ "index": 0, "id": "call_1", "function": { "name": "web_search", "arguments": "{\"query\":\"x\"}" } }] })).await;
    finish(&mut conn, "tool_calls", None).await;
    assert_eq!(rig.tool_event().await["call"]["status"], "awaiting");
    rig.decide(id, &t, 0, false, true).await.unwrap();
    let denied = rig.tool_event().await;
    assert_eq!((&denied["call"]["status"], &denied["call"]["result"], &denied["call"]["is_error"]), (&json!("denied"), &json!("用户不允许执行这次工具调用。"), &json!(true)));
    search.nobody_comes().await;
    let mut conn = model.next().await;
    let messages = conn.body["messages"].as_array().unwrap();
    assert_eq!(messages[2], json!({ "role": "tool", "tool_call_id": "call_1", "content": "用户不允许执行这次工具调用。" }));
    conn.begin().await;
    delta(&mut conn, json!({ "content": "好的，不搜了。" })).await;
    finish(&mut conn, "stop", None).await;
    let done = rig.done(&t["request"]).await;
    assert_eq!((&done["status"], &done["error"]), (&json!("done"), &Value::Null));
    let c = cmds::get(&rig.app, id).await.unwrap();
    assert_eq!(c["messages"][1]["tools"][0]["status"], "denied");
    assert_eq!(c["grants"], json!([]), "allow:false ignores remember");
}

#[tokio::test]
async fn stopping_while_awaiting_marks_the_call_stopped_and_history_goes_on() {
    let (mut rig, model, search) = (rig(), Server::new().await, Server::new().await);
    rig.use_service(format!("http://{}", model.addr));
    rig.search_key("brave", SEARCH_KEY).await;
    rig.search_at(&format!("http://{}", search.addr));
    let (id, version) = rig.create_tools(pick(None), true).await;
    let t = rig.send(id, None, version, "q").await;
    let mut conn = model.next().await;
    conn.begin().await;
    delta(&mut conn, json!({ "content": "我先查。" })).await;
    delta(&mut conn, json!({ "tool_calls": [
        { "index": 0, "id": "c0", "function": { "name": "web_search", "arguments": "{\"query\":\"a\"}" } },
        { "index": 1, "id": "c1", "function": { "name": "web_search", "arguments": "{\"query\":\"b\"}" } }
    ] })).await;
    finish(&mut conn, "tool_calls", None).await;
    let awaiting = rig.tool_event().await;
    assert_eq!(awaiting["call"]["seq"], 0);
    let request = t["request"].as_str().unwrap().to_string();
    assert!(rig.app.chats.stop(&request));
    // 停止后这条 request 的决定回 chat_tool_gone
    assert_eq!(code(rig.decide(id, &t, 0, true, false).await), Code::ChatToolGone);
    let stopped = rig.tool_event().await;
    assert_eq!((&stopped["call"]["seq"], &stopped["call"]["status"], &stopped["call"]["result"]), (&json!(0), &json!("stopped"), &Value::Null));
    let second = rig.tool_event().await;
    assert_eq!((&second["call"]["seq"], &second["call"]["status"]), (&json!(1), &json!("stopped")));
    let done = rig.done(&t["request"]).await;
    assert_eq!((&done["status"], &done["cancelled"], &done["error"]), (&json!("stopped"), &json!(true), &Value::Null));
    search.nobody_comes().await;
    let c = cmds::get(&rig.app, id).await.unwrap();
    assert_eq!(c["messages"][1]["status"], "stopped");
    let tools = c["messages"][1]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 2);
    assert!(tools.iter().all(|t| t["status"] == "stopped"));

    // 历史继续：assistant 带两个调用，每个都补一条“没有执行”
    let version = done["version"].as_i64().unwrap();
    let parent = t["reply"].as_i64();
    let t2 = rig.send(id, parent, version, "那算了").await;
    let conn = model.next().await;
    let messages = conn.body["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 5, "{messages:?}");
    assert_eq!((&messages[1]["role"], &messages[1]["content"]), (&json!("assistant"), &json!("我先查。")));
    assert_eq!(messages[1]["tool_calls"].as_array().unwrap().len(), 2);
    assert_eq!(messages[2], json!({ "role": "tool", "tool_call_id": "c0", "content": "这次调用没有执行：用户停止了回答。" }));
    assert_eq!(messages[3], json!({ "role": "tool", "tool_call_id": "c1", "content": "这次调用没有执行：用户停止了回答。" }));
    assert_eq!(messages[4], json!({ "role": "user", "content": "那算了" }));
    let mut conn = conn;
    conn.begin().await;
    delta(&mut conn, json!({ "content": "好。" })).await;
    finish(&mut conn, "stop", None).await;
    rig.done(&t2["request"]).await;
}

#[tokio::test]
async fn stopping_during_a_search_marks_it_stopped_and_sends_nothing_more() {
    let (mut rig, model, search) = (rig(), Server::new().await, Server::new().await);
    rig.use_service(format!("http://{}", model.addr));
    rig.search_key("brave", SEARCH_KEY).await;
    rig.search_at(&format!("http://{}", search.addr));
    let (id, version) = rig.create_tools(pick(None), true).await;
    let t = rig.send(id, None, version, "q").await;
    let mut conn = model.next().await;
    conn.begin().await;
    delta(&mut conn, json!({ "tool_calls": [{ "index": 0, "id": "c0", "function": { "name": "web_search", "arguments": "{\"query\":\"a\"}" } }] })).await;
    finish(&mut conn, "tool_calls", None).await;
    assert_eq!(rig.tool_event().await["call"]["status"], "awaiting");
    allow(&rig, id, &t, 0, false).await;
    assert_eq!(rig.tool_event().await["call"]["status"], "running");
    // 搜索服务收到了请求但不回答；随后停止
    let held = search.next().await;
    rig.app.chats.stop(t["request"].as_str().unwrap());
    let stopped = rig.tool_event().await;
    assert_eq!((&stopped["call"]["status"], &stopped["call"]["result"]), (&json!("stopped"), &Value::Null));
    let done = rig.done(&t["request"]).await;
    assert_eq!((&done["status"], &done["cancelled"]), (&json!("stopped"), &json!(true)));
    assert!(timeout(Duration::from_millis(300), model.next()).await.is_err(), "结果不发给模型");
    drop(held);
    let c = cmds::get(&rig.app, id).await.unwrap();
    assert_eq!(c["messages"][1]["tools"][0]["status"], "stopped");
}

#[tokio::test]
async fn remembering_a_tool_skips_the_next_question_until_the_target_changes() {
    let (mut rig, model, search) = (rig(), Server::new().await, Server::new().await);
    rig.use_service(format!("http://{}", model.addr));
    rig.search_key("brave", SEARCH_KEY).await;
    rig.search_at(&format!("http://{}", search.addr));
    let (id, version) = rig.create_tools(pick(None), true).await;
    let t = rig.send(id, None, version, "q").await;
    let mut conn = model.next().await;
    conn.begin().await;
    delta(&mut conn, json!({ "tool_calls": [
        { "index": 0, "id": "c0", "function": { "name": "web_search", "arguments": "{\"query\":\"a\"}" } },
        { "index": 1, "id": "c1", "function": { "name": "web_search", "arguments": "{\"query\":\"b\"}" } }
    ] })).await;
    finish(&mut conn, "tool_calls", None).await;
    assert_eq!(rig.tool_event().await["call"]["seq"], 0);
    allow(&rig, id, &t, 0, true).await;
    assert_eq!(rig.tool_event().await["call"]["status"], "running");
    let s1 = search.next().await;
    s1.answer("200 OK", &brave_ok()).await;
    assert_eq!(rig.tool_event().await["call"]["status"], "done");
    // 第二个调用直接用授权：从 running 开始，不再弹 awaiting
    let running = rig.tool_event().await;
    assert_eq!((&running["call"]["seq"], &running["call"]["status"]), (&json!(1), &json!("running")));
    let s2 = search.next().await;
    s2.answer("200 OK", &brave_ok()).await;
    assert_eq!(rig.tool_event().await["call"]["status"], "done");
    let mut conn = model.next().await;
    conn.begin().await;
    delta(&mut conn, json!({ "content": "done" })).await;
    finish(&mut conn, "stop", None).await;
    let done = rig.done(&t["request"]).await;
    let c = cmds::get(&rig.app, id).await.unwrap();
    assert_eq!(c["grants"], json!([{ "server": "search", "tool": "web_search" }]));
    // 下一次同一对话、同一目的地、同一目标：直接 running
    let version = done["version"].as_i64().unwrap();
    let parent = t["reply"].as_i64();
    let t2 = rig.send(id, parent, version, "again").await;
    let mut conn = model.next().await;
    conn.begin().await;
    delta(&mut conn, json!({ "tool_calls": [{ "index": 0, "id": "c2", "function": { "name": "web_search", "arguments": "{\"query\":\"a\"}" } }] })).await;
    finish(&mut conn, "tool_calls", None).await;
    let ev = rig.tool_event().await;
    assert_eq!((&ev["call"]["status"], &ev["call"]["seq"]), (&json!("running"), &json!(0)));
    search.next().await.answer("200 OK", &brave_ok()).await;
    assert_eq!(rig.tool_event().await["call"]["status"], "done");
    let mut conn = model.next().await;
    conn.begin().await;
    delta(&mut conn, json!({ "content": "ok" })).await;
    finish(&mut conn, "stop", None).await;
    let done2 = rig.done(&t2["request"]).await;
    // 换目标清掉授权
    let v = cmds::set_target(&rig.app, id, pick(Some("other")).unwrap()).await.unwrap()["version"].as_i64().unwrap();
    assert!(v > done2["version"].as_i64().unwrap());
    let c = cmds::get(&rig.app, id).await.unwrap();
    assert_eq!(c["grants"], json!([]));
    let t3 = rig.send(id, t2["reply"].as_i64(), v, "third").await;
    let mut conn = model.next().await;
    conn.begin().await;
    delta(&mut conn, json!({ "tool_calls": [{ "index": 0, "id": "c3", "function": { "name": "web_search", "arguments": "{\"query\":\"a\"}" } }] })).await;
    finish(&mut conn, "tool_calls", None).await;
    assert_eq!(rig.tool_event().await["call"]["status"], "awaiting");
    rig.decide(id, &t3, 0, false, false).await.unwrap();
    assert_eq!(rig.tool_event().await["call"]["status"], "denied");
    let mut conn = model.next().await;
    conn.begin().await;
    delta(&mut conn, json!({ "content": "no" })).await;
    finish(&mut conn, "stop", None).await;
    rig.done(&t3["request"]).await;
}

/// 正在运行（或等确认）的回复里，用户在本对话关掉了联网搜索：后续调用即使有“本次对话内允许”，也不再发出搜索请求。
#[tokio::test]
async fn turning_search_off_in_the_conversation_stops_a_remembered_call_before_dispatch() {
    let (mut rig, model, search) = (rig(), Server::new().await, Server::new().await);
    rig.use_service(format!("http://{}", model.addr));
    rig.search_key("brave", SEARCH_KEY).await;
    rig.search_at(&format!("http://{}", search.addr));
    let (id, version) = rig.create_tools(pick(None), true).await;
    let t = rig.send(id, None, version, "q").await;
    let mut conn = model.next().await;
    conn.begin().await;
    delta(&mut conn, json!({ "tool_calls": [
        { "index": 0, "id": "c0", "function": { "name": "web_search", "arguments": "{\"query\":\"a\"}" } },
        { "index": 1, "id": "c1", "function": { "name": "web_search", "arguments": "{\"query\":\"b\"}" } }
    ] })).await;
    finish(&mut conn, "tool_calls", None).await;
    assert_eq!(rig.tool_event().await["call"]["status"], "awaiting");
    allow(&rig, id, &t, 0, true).await;
    assert_eq!(rig.tool_event().await["call"]["status"], "running");
    let held = search.next().await; // 第一个搜索收下不答
    // 回复还在跑时，用户在本对话里关掉联网搜索
    cmds::set_tools(&rig.app, id, ToolsChoice { search: false, mcp: vec![] }).await.unwrap();
    held.answer("200 OK", &brave_ok()).await;
    assert_eq!(rig.tool_event().await["call"]["status"], "done");
    // 第二个调用原本被“本次对话内允许”覆盖，但搜索已关：不再发请求，记为失败
    let running = rig.tool_event().await;
    assert_eq!((&running["call"]["seq"], &running["call"]["status"]), (&json!(1), &json!("running")));
    let stopped = rig.tool_event().await;
    assert_eq!((&stopped["call"]["seq"], &stopped["call"]["status"], &stopped["call"]["is_error"]), (&json!(1), &json!("failed"), &json!(true)));
    assert!(stopped["call"]["result"].as_str().unwrap().contains("关闭"), "{:?}", stopped);
    search.nobody_comes().await;
    let mut conn = model.next().await;
    let messages = conn.body["messages"].as_array().unwrap();
    assert_eq!(messages[2]["tool_call_id"], "c0");
    assert!(messages[2]["content"].as_str().unwrap().contains("标题一"));
    assert!(messages[3]["content"].as_str().unwrap().contains("关闭"));
    conn.begin().await;
    delta(&mut conn, json!({ "content": "好。" })).await;
    finish(&mut conn, "stop", None).await;
    rig.done(&t["request"]).await;
    let c = cmds::get(&rig.app, id).await.unwrap();
    assert_eq!(c["tools"], json!({ "search": false, "mcp": [] }));
    assert_eq!(c["messages"][1]["tools"][1]["status"], "failed");
}

#[tokio::test]
async fn invalid_arguments_and_unknown_tools_fail_without_asking() {
    let (mut rig, model, search) = (rig(), Server::new().await, Server::new().await);
    rig.use_service(format!("http://{}", model.addr));
    rig.search_key("brave", SEARCH_KEY).await;
    rig.search_at(&format!("http://{}", search.addr));
    let (id, version) = rig.create_tools(pick(None), true).await;
    let t = rig.send(id, None, version, "q").await;
    let mut conn = model.next().await;
    conn.begin().await;
    delta(&mut conn, json!({ "tool_calls": [
        { "index": 0, "id": "bad", "function": { "name": "web_search", "arguments": "not json" } },
        { "index": 1, "id": "missing", "function": { "name": "web_search", "arguments": "{\"query\":\"  \"}" } },
        { "index": 2, "id": "unknown", "function": { "name": "run_command", "arguments": "{\"cmd\":\"rm\"}" } }
    ] })).await;
    finish(&mut conn, "tool_calls", None).await;
    for (seq, want) in [(0, "bad"), (1, "missing"), (2, "unknown")] {
        let ev = rig.tool_event().await;
        assert_eq!((&ev["call"]["seq"], &ev["call"]["status"], &ev["call"]["is_error"]), (&json!(seq), &json!("failed"), &json!(true)));
        assert_eq!(ev["call"]["call_id"], want);
        assert_eq!(ev["call"]["result"], match seq {
            0 => "工具参数不是有效的 JSON 对象，没有执行",
            1 => "工具参数无效：需要一个非空的 query 字符串，没有执行",
            _ => "未知工具：run_command，没有执行",
        });
        assert_eq!(ev["call"]["ms"], Value::Null);
    }
    let mut conn = model.next().await;
    let messages = conn.body["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 5);
    assert_eq!(messages[2]["role"], "tool");
    assert_eq!(messages[2]["content"], "工具参数不是有效的 JSON 对象，没有执行");
    assert_eq!(messages[3]["content"], "工具参数无效：需要一个非空的 query 字符串，没有执行");
    assert_eq!(messages[4]["content"], "未知工具：run_command，没有执行");
    conn.begin().await;
    delta(&mut conn, json!({ "content": "我换个参数。" })).await;
    finish(&mut conn, "stop", None).await;
    let done = rig.done(&t["request"]).await;
    assert_eq!(done["status"], "done");
    search.nobody_comes().await;
    let c = cmds::get(&rig.app, id).await.unwrap();
    let tools = c["messages"][1]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 3);
    assert_eq!(tools[2]["server"], "unknown");
    assert_eq!(tools[2]["function_name"], "run_command");
}

#[tokio::test]
async fn a_service_that_refuses_tools_says_chat_tools_refused_but_a_plain_chat_does_not_change() {
    let (mut rig, server) = (rig(), Server::new().await);
    rig.use_service(format!("http://{}", server.addr));
    rig.search_key("brave", SEARCH_KEY).await;
    let body = json!({ "error": { "message": "tools are not supported by this model", "code": null } }).to_string();
    // 没选工具：请求里没有 tools，错误还是 chat_service_refused
    let (plain, v) = rig.create(pick(None)).await;
    let t = rig.send(plain, None, v, "hi").await;
    let conn = server.next().await;
    assert_eq!(conn.body, json!({ "model": "model-a", "stream": true, "stream_options": { "include_usage": true }, "messages": [{ "role": "user", "content": "hi" }] }));
    conn.answer("400 Bad Request", &body).await;
    assert_eq!(rig.done(&t["request"]).await["error"]["code"], "chat_service_refused");
    // 选了工具：同样的 400 变成 chat_tools_refused，带原话
    let (id, v) = rig.create_tools(pick(None), true).await;
    let t = rig.send(id, None, v, "hi").await;
    let conn = server.next().await;
    assert!(conn.body["tools"].is_array());
    conn.answer("400 Bad Request", &body).await;
    let done = rig.done(&t["request"]).await;
    assert_eq!(done["status"], "failed");
    assert_eq!((&done["error"]["code"], &done["error"]["params"]["said"]), (&json!("chat_tools_refused"), &json!("tools are not supported by this model")));
    // 流里报错（第二轮）也一样
    let (id, v) = rig.create_tools(pick(None), true).await;
    let t = rig.send(id, None, v, "hi").await;
    let mut conn = server.next().await;
    conn.begin().await;
    delta(&mut conn, json!({ "tool_calls": [{ "index": 0, "id": "c0", "function": { "name": "web_search", "arguments": "{\"query\":\"a\"}" } }] })).await;
    finish(&mut conn, "tool_calls", None).await;
    // 用拒绝掉的确认让第二轮继续到模型
    rig.tool_event().await;
    rig.decide(id, &t, 0, false, false).await.unwrap();
    rig.tool_event().await;
    let conn2 = server.next().await;
    assert_eq!(conn2.body["messages"][2]["content"], "用户不允许执行这次工具调用。");
    conn2.answer("200 OK", &format!("data: {}\n\n", json!({ "error": { "message": "thought_signature is missing" } }))).await;
    drop(conn);
    let done = rig.done(&t["request"]).await;
    assert_eq!((&done["error"]["code"], &done["error"]["params"]["said"]), (&json!("chat_tools_refused"), &json!("thought_signature is missing")), "{done}");
}

#[tokio::test]
async fn gemini_style_calls_without_index_and_opaque_fields_go_back_only_to_the_same_target() {
    let (mut rig, model, search) = (rig(), Server::new().await, Server::new().await);
    rig.use_service(format!("http://{}", model.addr));
    rig.search_key("brave", SEARCH_KEY).await;
    rig.search_at(&format!("http://{}", search.addr));
    let (id, version) = rig.create_tools(pick(None), true).await;
    let t = rig.send(id, None, version, "q").await;
    let mut conn = model.next().await;
    conn.begin().await;
    // 没有 index；extra_content 在另一片段；encrypted_content 是只有它的空帧
    delta(&mut conn, json!({ "tool_calls": [{ "id": "call_g", "type": "function", "function": { "name": "web_search", "arguments": "{\"query\":\"x\"}" }, "extra_content": { "google": { "thought_signature": "sig-round0" } } }] })).await;
    delta(&mut conn, json!({ "encrypted_content": "cipher-round0" })).await;
    finish(&mut conn, "tool_calls", None).await;
    assert_eq!(rig.tool_event().await["call"]["status"], "awaiting");
    allow(&rig, id, &t, 0, false).await;
    assert_eq!(rig.tool_event().await["call"]["status"], "running");
    search.next().await.answer("200 OK", &brave_ok()).await;
    assert_eq!(rig.tool_event().await["call"]["status"], "done");
    // 同一个目标的第二轮：签名和密文原样回到助手消息/工具调用上
    let mut conn = model.next().await;
    let assistant = &conn.body["messages"][1];
    assert_eq!(assistant["encrypted_content"], "cipher-round0");
    assert_eq!(assistant["tool_calls"][0]["extra_content"], json!({ "google": { "thought_signature": "sig-round0" } }));
    conn.begin().await;
    delta(&mut conn, json!({ "content": "答" })).await;
    finish(&mut conn, "stop", None).await;
    let done = rig.done(&t["request"]).await;
    // 用户下一句，同一目标：仍带
    let t2 = rig.send(id, t["reply"].as_i64(), done["version"].as_i64().unwrap(), "next").await;
    let mut conn = model.next().await;
    let messages = conn.body["messages"].as_array().unwrap();
    let assistant = messages.iter().find(|m| m["role"] == "assistant").unwrap();
    assert_eq!(assistant["encrypted_content"], "cipher-round0");
    assert_eq!(assistant["tool_calls"][0]["extra_content"], json!({ "google": { "thought_signature": "sig-round0" } }));
    conn.begin().await;
    delta(&mut conn, json!({ "content": "好" })).await;
    finish(&mut conn, "stop", None).await;
    let done2 = rig.done(&t2["request"]).await;
    // 换模型（同一服务、不同模型 = 另一个目标）：不透明字段和思考都不回传
    let v = cmds::set_target(&rig.app, id, Pick::Service { key_ref: "ref-1".into(), model: Some("model-b".into()) }).await.unwrap()["version"].as_i64().unwrap();
    assert!(v > done2["version"].as_i64().unwrap());
    let t3 = rig.send(id, t2["reply"].as_i64(), v, "third").await;
    let conn = model.next().await;
    let assistant = conn.body["messages"].as_array().unwrap().iter().find(|m| m["role"] == "assistant").unwrap();
    assert!(assistant.get("encrypted_content").is_none());
    assert!(assistant["tool_calls"][0].get("extra_content").is_none());
    assert!(assistant.get("reasoning_content").is_none() && assistant.get("reasoning").is_none());
    let mut conn = conn;
    conn.begin().await;
    delta(&mut conn, json!({ "content": "end" })).await;
    finish(&mut conn, "stop", None).await;
    rig.done(&t3["request"]).await;
}

#[tokio::test]
async fn a_search_that_times_out_fails_the_call_but_the_conversation_goes_on() {
    let (mut rig, model, search) = (rig_with(|app| app.chats.search_timeout = Duration::from_millis(150)), Server::new().await, Server::new().await);
    rig.use_service(format!("http://{}", model.addr));
    rig.search_key("brave", SEARCH_KEY).await;
    rig.search_at(&format!("http://{}", search.addr));
    let (id, version) = rig.create_tools(pick(None), true).await;
    let t = rig.send(id, None, version, "q").await;
    let mut conn = model.next().await;
    conn.begin().await;
    delta(&mut conn, json!({ "tool_calls": [{ "index": 0, "id": "c0", "function": { "name": "web_search", "arguments": "{\"query\":\"timeout\"}" } }] })).await;
    finish(&mut conn, "tool_calls", None).await;
    rig.tool_event().await;
    allow(&rig, id, &t, 0, false).await;
    rig.tool_event().await;
    let held = search.next().await; // 收下请求，不回答
    let failed = rig.tool_event().await;
    assert_eq!((&failed["call"]["status"], &failed["call"]["is_error"]), (&json!("failed"), &json!(true)));
    assert_eq!(failed["call"]["result"], "搜索失败：api.search.brave.com 没有及时回应");
    assert!(failed["call"]["ms"].as_i64().is_some());
    let mut conn = model.next().await;
    assert!(conn.body["messages"][2]["content"].as_str().unwrap().contains("没有及时回应"));
    conn.begin().await;
    delta(&mut conn, json!({ "content": "搜索超时了。" })).await;
    finish(&mut conn, "stop", None).await;
    let done = rig.done(&t["request"]).await;
    assert_eq!(done["status"], "done");
    drop(held);
}

#[tokio::test]
async fn a_grant_is_ignored_when_the_search_provider_changes() {
    let (mut rig, model, search) = (rig(), Server::new().await, Server::new().await);
    rig.use_service(format!("http://{}", model.addr));
    rig.search_key("brave", SEARCH_KEY).await;
    rig.search_at(&format!("http://{}", search.addr));
    let (id, version) = rig.create_tools(pick(None), true).await;
    let t = rig.send(id, None, version, "q").await;
    let mut conn = model.next().await;
    conn.begin().await;
    delta(&mut conn, json!({ "tool_calls": [{ "index": 0, "id": "c0", "function": { "name": "web_search", "arguments": "{\"query\":\"a\"}" } }] })).await;
    finish(&mut conn, "tool_calls", None).await;
    rig.tool_event().await;
    allow(&rig, id, &t, 0, true).await;
    rig.tool_event().await;
    search.next().await.answer("200 OK", &brave_ok()).await;
    rig.tool_event().await;
    let mut conn = model.next().await;
    conn.begin().await;
    delta(&mut conn, json!({ "content": "ok" })).await;
    finish(&mut conn, "stop", None).await;
    let done = rig.done(&t["request"]).await;
    assert_eq!(cmds::get(&rig.app, id).await.unwrap()["grants"], json!([{ "server": "search", "tool": "web_search" }]));
    // 换到博查：旧密钥保留（每家一个槽），授权清掉
    rig.save_search(Some("bocha"), Some("bocha-new-key"), false).await.unwrap();
    assert_eq!(rig.app.chats.search_secrets.get("chat_search_key_brave").unwrap().as_deref(), Some(SEARCH_KEY));
    assert_eq!(rig.app.chats.search_secrets.get("chat_search_key_bocha").unwrap().as_deref(), Some("bocha-new-key"));
    assert_eq!(cmds::get(&rig.app, id).await.unwrap()["grants"], json!([]));
    let t2 = rig.send(id, t["reply"].as_i64(), done["version"].as_i64().unwrap(), "again").await;
    let mut conn = model.next().await;
    assert!(conn.body["tools"].is_array(), "博查也能用");
    conn.begin().await;
    delta(&mut conn, json!({ "tool_calls": [{ "index": 0, "id": "c1", "function": { "name": "web_search", "arguments": "{\"query\":\"b\"}" } }] })).await;
    finish(&mut conn, "tool_calls", None).await;
    assert_eq!(rig.tool_event().await["call"]["status"], "awaiting");
    allow(&rig, id, &t2, 0, false).await;
    rig.tool_event().await;
    let sc = search.next().await;
    assert!(sc.head.starts_with("POST /v1/web-search "));
    assert!(sc.head.to_ascii_lowercase().contains("authorization: bearer bocha-new-key"));
    assert_eq!(sc.body, json!({ "query": "b", "count": 10, "summary": true }));
    sc.answer("200 OK", &json!({ "data": { "webPages": { "value": [{ "name": "博查结果", "url": "https://example.cn/1", "summary": "摘要", "snippet": "短的" }] } } }).to_string()).await;
    let done_tool = rig.tool_event().await;
    assert_eq!(done_tool["call"]["status"], "done");
    assert!(done_tool["call"]["result"].as_str().unwrap().contains("1. 博查结果\n   https://example.cn/1\n   摘要"));
    let mut conn = model.next().await;
    conn.begin().await;
    delta(&mut conn, json!({ "content": "好" })).await;
    finish(&mut conn, "stop", None).await;
    rig.done(&t2["request"]).await;
}

#[tokio::test]
async fn search_settings_are_saved_read_and_cleared_without_network_or_key_leaks() {
    let rig = rig();
    let initial = cmds::tools_get(&rig.app).await.unwrap();
    assert_eq!(initial["mcp"], json!([]));
    assert_eq!((initial["search"]["configured"].as_bool(), initial["search"]["provider"].as_str(), initial["search"]["host"].as_str()), (Some(false), Some("auto"), Some("www.bing.com")));
    assert_eq!(initial["search"]["keys"]["brave"], false);
    let saved = rig.save_search(Some("brave"), Some(SEARCH_KEY), false).await.unwrap();
    assert_eq!((saved["search"]["configured"].as_bool(), saved["search"]["provider"].as_str(), saved["search"]["host"].as_str(), saved["search"]["has_key"].as_bool()), (Some(true), Some("brave"), Some("api.search.brave.com"), Some(true)));
    assert!(!saved.to_string().contains(SEARCH_KEY));
    assert_eq!(rig.app.chats.search_secrets.get("chat_search_key_brave").unwrap().as_deref(), Some(SEARCH_KEY));
    assert_eq!(cmds::tools_get(&rig.app).await.unwrap()["search"]["provider"], "brave");
    // 同一家、不给 key：保留已存密钥
    assert_eq!(rig.save_search(Some("brave"), None, false).await.unwrap()["search"]["configured"], true);
    assert_eq!(rig.app.chats.search_secrets.get("chat_search_key_brave").unwrap().as_deref(), Some(SEARCH_KEY));
    // 换一家、没给 key 且没有存过它自己的 key：拒绝
    assert_eq!(code(rig.save_search(Some("bocha"), None, false).await), Code::ChatSearchKey);
    // 空密钥或带空白的密钥：拒绝（AnySearch 的密钥可选，另外验）
    for bad in ["", " ", "sk-bad key", "sk-隐藏"] {
        assert_eq!(code(rig.save_search(Some("bocha"), Some(bad), false).await), Code::ChatSearchKey, "{bad:?}");
    }
    // 未知 provider 和没指定 provider：拒绝
    assert_eq!(code(rig.save_search(Some("unknown"), Some("x"), false).await), Code::ChatNotAccepted);
    assert_eq!(code(rig.save_search(None, None, false).await), Code::ChatNotAccepted);
    // 换到博查：两家各自保留密钥，状态只回显不保存密钥的标记
    let saved = rig.save_search(Some("bocha"), Some("bocha-key-123"), false).await.unwrap();
    assert_eq!((saved["search"]["provider"].as_str(), saved["search"]["host"].as_str()), (Some("bocha"), Some("api.bocha.cn")));
    assert_eq!(saved["search"]["keys"]["brave"], true);
    assert_eq!(saved["search"]["keys"]["bocha"], true);
    assert!(!saved.to_string().contains("bocha-key-123"));
    assert_eq!(rig.app.chats.search_secrets.get("chat_search_key_brave").unwrap().as_deref(), Some(SEARCH_KEY));
    assert_eq!(rig.app.chats.search_secrets.get("chat_search_key_bocha").unwrap().as_deref(), Some("bocha-key-123"));
    // 换回 Brave 不用重新填 key；自动（浏览器）是真实选项，密钥保留但不使用
    assert_eq!(rig.save_search(Some("brave"), None, false).await.unwrap()["search"]["provider"], "brave");
    let auto = rig.save_search(Some("auto"), None, false).await.unwrap();
    assert_eq!((auto["search"]["configured"].as_bool(), auto["search"]["provider"].as_str(), auto["search"]["host"].as_str()), (Some(false), Some("auto"), Some("www.bing.com")));
    // AnySearch 不需要 key
    let any = rig.save_search(Some("anysearch"), None, false).await.unwrap();
    assert_eq!((any["search"]["provider"].as_str(), any["search"]["has_key"].as_bool()), (Some("anysearch"), Some(false)));
    // 新增的其它服务也能保存自己的密钥
    for (provider, key) in [("tinyfish", "tf-key"), ("tavily", "tvly-key"), ("exa", "exa-key"), ("serper", "serper-key"), ("zhipu", "zhipu-key")] {
        let s = rig.save_search(Some(provider), Some(key), false).await.unwrap();
        assert_eq!(s["search"]["provider"], provider);
        assert_eq!(rig.app.chats.search_secrets.get(&format!("chat_search_key_{provider}")).unwrap().as_deref(), Some(key));
    }
    // 移除单个服务的密钥：只删除选中的那个，其它服务的密钥保留；移除当前服务后回到自动（浏览器）
    let saved = rig.save_search(Some("brave"), Some(SEARCH_KEY), false).await.unwrap();
    assert_eq!(saved["search"]["provider"], "brave");
    let saved = rig.save_search(Some("bocha"), Some("bocha-key-123"), false).await.unwrap();
    assert_eq!(saved["search"]["keys"]["brave"], true);
    let only_brave_removed = rig.save_search(Some("brave"), None, true).await.unwrap();
    assert_eq!((only_brave_removed["search"]["provider"].as_str(), only_brave_removed["search"]["keys"]["brave"].as_bool(), only_brave_removed["search"]["keys"]["bocha"].as_bool()), (Some("bocha"), Some(false), Some(true)));
    assert_eq!(rig.app.chats.search_secrets.get("chat_search_key_brave").unwrap(), None);
    assert_eq!(rig.app.chats.search_secrets.get("chat_search_key_bocha").unwrap().as_deref(), Some("bocha-key-123"));
    let bocha_removed = rig.save_search(Some("bocha"), None, true).await.unwrap();
    assert_eq!((bocha_removed["search"]["provider"].as_str(), bocha_removed["search"]["keys"]["bocha"].as_bool()), (Some("auto"), Some(false)));
    assert_eq!(rig.app.chats.search_secrets.get("chat_search_key_bocha").unwrap(), None);
    // clear key 不能和 key 混用；auto 没有可删的 key
    assert_eq!(code(rig.save_search(Some("brave"), Some("x"), true).await), Code::ChatNotAccepted);
    assert_eq!(code(rig.save_search(Some("auto"), None, true).await), Code::ChatNotAccepted);
    // 清掉全部（无 provider）：回到自动（浏览器）
    rig.save_search(Some("brave"), Some(SEARCH_KEY), false).await.unwrap();
    rig.save_search(Some("bocha"), Some("bocha-key-123"), false).await.unwrap();
    let cleared = rig.save_search(None, None, true).await.unwrap();
    assert_eq!((cleared["search"]["configured"].as_bool(), cleared["search"]["provider"].as_str(), cleared["search"]["host"].as_str()), (Some(false), Some("auto"), Some("www.bing.com")));
    for p in ["brave", "bocha", "tinyfish", "anysearch", "tavily", "exa", "serper", "zhipu"] {
        assert_eq!(rig.app.chats.search_secrets.get(&format!("chat_search_key_{p}")).unwrap(), None);
    }
}

#[tokio::test]
async fn search_settings_never_request_the_network() {
    let (rig, server) = (rig(), Server::new().await);
    rig.search_at(&format!("http://{}", server.addr));
    rig.search_key("brave", SEARCH_KEY).await;
    rig.search_key("bocha", "bocha-key").await;
    rig.save_search(None, None, true).await.unwrap();
    server.nobody_comes().await;
}

#[tokio::test]
async fn the_same_call_twenty_times_in_a_row_stops_the_reply() {
    let (mut rig, model, search) = (rig(), Server::new().await, Server::new().await);
    rig.use_service(format!("http://{}", model.addr));
    rig.search_key("brave", SEARCH_KEY).await;
    rig.search_at(&format!("http://{}", search.addr));
    let (id, version) = rig.create_tools(pick(None), true).await;
    let t = rig.send(id, None, version, "loop").await;
    let mut conn = model.next().await;
    conn.begin().await;
    delta(&mut conn, json!({ "tool_calls": [{ "index": 0, "id": "c0", "function": { "name": "web_search", "arguments": "{\"query\":\"same\"}" } }] })).await;
    finish(&mut conn, "tool_calls", None).await;
    rig.tool_event().await;
    allow(&rig, id, &t, 0, true).await;
    rig.tool_event().await;
    search.next().await.answer("200 OK", &brave_ok()).await;
    rig.tool_event().await;
    // 第 2 到第 19 个相同调用：有授权直接执行
    for i in 1..19 {
        let mut conn = model.next().await;
        conn.begin().await;
        delta(&mut conn, json!({ "tool_calls": [{ "index": 0, "id": format!("c{i}"), "function": { "name": "web_search", "arguments": "{\"query\":\"same\"}" } }] })).await;
        finish(&mut conn, "tool_calls", None).await;
        let ev = rig.tool_event().await;
        assert_eq!((&ev["call"]["status"], &ev["call"]["seq"]), (&json!("running"), &json!(i)));
        search.next().await.answer("200 OK", &brave_ok()).await;
        assert_eq!(rig.tool_event().await["call"]["status"], "done");
    }
    // 第 20 个：不再执行，整条回答按卡住停止
    let mut conn = model.next().await;
    conn.begin().await;
    delta(&mut conn, json!({ "tool_calls": [{ "index": 0, "id": "c19", "function": { "name": "web_search", "arguments": "{\"query\":\"same\"}" } }] })).await;
    finish(&mut conn, "tool_calls", None).await;
    let stopped = rig.tool_event().await;
    assert_eq!((&stopped["call"]["seq"], &stopped["call"]["status"], &stopped["call"]["result"]), (&json!(19), &json!("stopped"), &Value::Null));
    let done = rig.done(&t["request"]).await;
    assert_eq!((&done["status"], &done["error"]["code"]), (&json!("failed"), &json!("chat_tools_repeat")));
    search.nobody_comes().await;
    model.nobody_comes().await;
    let c = cmds::get(&rig.app, id).await.unwrap();
    let tools = c["messages"][1]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 20);
    assert_eq!(tools[19]["status"], "stopped");
}

#[tokio::test]
async fn a_local_tool_result_that_does_not_fit_stops_with_chat_tools_space() {
    let (mut rig, model, search) = (rig(), Server::new().await, Server::new().await);
    rig.run_local(&model, "llama_cpp");
    rig.app.instance.lock().unwrap().ctx = 40;
    rig.search_key("brave", SEARCH_KEY).await;
    rig.search_at(&format!("http://{}", search.addr));
    let (id, version) = rig.create_tools(Some(Pick::Local {}), true).await;
    let t = rig.send(id, None, version, "q").await;
    let mut conn = model.next_local().await;
    assert_eq!(conn.body["tools"][0]["function"]["name"], "web_search");
    conn.begin().await;
    delta(&mut conn, json!({ "tool_calls": [{ "index": 0, "id": "c0", "function": { "name": "web_search", "arguments": "{\"query\":\"a\"}" } }] })).await;
    finish(&mut conn, "tool_calls", None).await;
    rig.tool_event().await;
    allow(&rig, id, &t, 0, false).await;
    rig.tool_event().await;
    search.next().await.answer("200 OK", &brave_ok()).await;
    assert_eq!(rig.tool_event().await["call"]["status"], "done");
    let done = rig.done(&t["request"]).await;
    assert_eq!(done["error"]["code"], "chat_tools_space");
    assert!(done["error"]["params"]["used"].as_i64().unwrap() > 40);
    assert_eq!(done["error"]["params"]["max"], 40);
    model.nobody_comes().await;
    let c = cmds::get(&rig.app, id).await.unwrap();
    assert_eq!(c["messages"][1]["tools"][0]["status"], "done");
}

#[tokio::test]
async fn reopened_conversations_turn_unfinished_calls_into_interrupted_and_keep_going() {
    let (mut rig, model, search) = (rig(), Server::new().await, Server::new().await);
    rig.use_service(format!("http://{}", model.addr));
    rig.search_key("brave", SEARCH_KEY).await;
    rig.search_at(&format!("http://{}", search.addr));
    let (id, version) = rig.create_tools(pick(None), true).await;
    // 直接写一条停在 awaiting 的调用，和一次没有正常结束的进程留下的库一样
    let store = rig.store().await;
    let turn = store.begin_turn(TurnRequest { conversation: id, parent: None, expected_version: version, op: TurnOp::Send { content: "q".into(), files: vec![] } }).unwrap();
    store.begin_round(turn.reply, 0, 0).unwrap();
    store.append_round(turn.reply, 0, "我先查。", "", "", ReasoningField::ReasoningContent, None).unwrap();
    store.flush_reply(turn.reply).unwrap();
    store
        .add_tool_call(
            turn.reply,
            &plinth_chatstore::ToolCall {
                seq: 0,
                round: 0,
                at: 4,
                call_id: "c0".into(),
                server: "search".into(),
                tool: "web_search".into(),
                function_name: "web_search".into(),
                arguments: "{\"query\":\"a\"}".into(),
                status: ToolStatus::Awaiting,
                result: None,
                is_error: false,
                ms: None,
                extra: None,
            },
        )
        .unwrap();
    let interrupted = store.finish(turn.reply, Finish { status: Status::Interrupted, content: Some("我先查。".into()), thinking: None, ..Finish::new(Status::Interrupted) }).unwrap();
    drop(store);
    rig.app.chats.close(Leaving::Quit).await;
    rig.app.chats.reopen().await;
    let c = cmds::get(&rig.app, id).await.unwrap();
    assert_eq!(c["messages"][1]["status"], "interrupted");
    assert_eq!(c["messages"][1]["tools"][0]["status"], "interrupted");
    // 接着对话：历史里补上“没有执行”，能继续发送
    let t = rig.send(id, Some(turn.reply.0), interrupted, "继续").await;
    let mut conn = model.next().await;
    let messages = conn.body["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 4, "{messages:?}");
    assert_eq!(messages[1]["tool_calls"][0]["id"], "c0");
    assert_eq!(messages[2], json!({ "role": "tool", "tool_call_id": "c0", "content": "这次调用没有执行：用户停止了回答。" }));
    assert_eq!(messages[3], json!({ "role": "user", "content": "继续" }));
    conn.begin().await;
    delta(&mut conn, json!({ "content": "好的。" })).await;
    finish(&mut conn, "stop", None).await;
    rig.done(&t["request"]).await;
}

#[tokio::test]
async fn capabilities_read_props_and_unknown_engines_allow_a_try() {
    let server = Server::new().await;
    let mut inst = Instance { state: "running", port: server.addr.rsplit(':').next().unwrap().parse().unwrap(), ..Instance::stopped() };
    // /props 报支持
    let props = async {
        let conn = server.next().await;
        assert!(conn.head.starts_with("GET /props "), "{}", conn.head);
        conn.answer("200 OK", &json!({ "chat_template_caps": { "supports_tools": true } }).to_string()).await;
    };
    let (_, got) = tokio::join!(props, crate::real::chat::template_supports_tools(&inst));
    assert_eq!(got, Some(true));
    // /props 报不支持
    let props = async {
        let conn = server.next().await;
        conn.answer("200 OK", &json!({ "chat_template_caps": { "supports_tools": false } }).to_string()).await;
    };
    let (_, got) = tokio::join!(props, crate::real::chat::template_supports_tools(&inst));
    assert_eq!(got, Some(false));
    // 不报（NInfer）或读不到：不知道
    let props = async {
        let conn = server.next().await;
        conn.answer("200 OK", &json!({ "chat_template_caps": {} }).to_string()).await;
    };
    let (_, got) = tokio::join!(props, crate::real::chat::template_supports_tools(&inst));
    assert_eq!(got, None);
    inst.port = 0;
    assert_eq!(crate::real::chat::template_supports_tools(&inst).await, None);
}

#[tokio::test]
async fn tool_settings_and_mcp_interface_stubs_answer_as_documented() {
    let (rig, model) = (rig(), Server::new().await);
    rig.use_service(format!("http://{}", model.addr));
    let (id, version) = rig.create(None).await;
    // chats_set_tools: 未知的 MCP 服务器被拒绝，搜索可保存
    assert_eq!(code(cmds::set_tools(&rig.app, id, ToolsChoice { search: true, mcp: vec!["m1".into()] }).await), Code::ChatNotAccepted);
    let v = cmds::set_tools(&rig.app, id, ToolsChoice { search: true, mcp: vec![] }).await.unwrap();
    assert_eq!(v["version"], version + 1);
    assert_eq!(v["tools"], json!({ "search": true, "mcp": [] }));
    assert_eq!(cmds::get(&rig.app, id).await.unwrap()["tools"], json!({ "search": true, "mcp": [] }));
    // chats_tool_forget 只能清一个或全部
    assert_eq!(code(cmds::forget(&rig.app, ForgetReq { id, server: Some("search".into()), tool: None })), Code::ChatNotAccepted);
    assert_eq!(cmds::forget(&rig.app, ForgetReq { id, server: None, tool: None }).unwrap(), json!({}));
    // 没有 await 的调用决定回 chat_tool_gone
    assert_eq!(code(cmds::decide(&rig.app, DecideReq { id, request: "turn-x".into(), seq: 0, allow: true, remember: false })), Code::ChatToolGone);
}

#[tokio::test]
async fn a_local_engine_that_refuses_tools_also_says_chat_tools_refused() {
    let (mut rig, model) = (rig(), Server::new().await);
    rig.run_local(&model, "llama_cpp");
    rig.search_key("brave", SEARCH_KEY).await;
    let (id, version) = rig.create_tools(Some(Pick::Local {}), true).await;
    let t = rig.send(id, None, version, "hi").await;
    let conn = model.next_local().await;
    assert!(conn.body["tools"].is_array());
    conn.answer("400 Bad", &json!({ "error": { "message": "tools param requires --jinja flag", "code": 400 } }).to_string()).await;
    let done = rig.done(&t["request"]).await;
    assert_eq!((&done["error"]["code"], &done["error"]["params"]["said"]), (&json!("chat_tools_refused"), &json!("tools param requires --jinja flag")));
}

#[tokio::test]
async fn changing_or_clearing_the_search_service_while_a_call_waits_fails_it_without_sending() {
    let (mut rig, model, search) = (rig(), Server::new().await, Server::new().await);
    rig.use_service(format!("http://{}", model.addr));
    rig.search_key("brave", SEARCH_KEY).await;
    rig.search_at(&format!("http://{}", search.addr));
    let (id, version) = rig.create_tools(pick(None), true).await;
    let t = rig.send(id, None, version, "q").await;
    let mut conn = model.next().await;
    conn.begin().await;
    delta(&mut conn, json!({ "tool_calls": [{ "index": 0, "id": "c0", "function": { "name": "web_search", "arguments": "{\"query\":\"secret words\"}" } }] })).await;
    finish(&mut conn, "tool_calls", None).await;
    assert_eq!(rig.tool_event().await["call"]["status"], "awaiting");
    // 确认框弹着时，用户把搜索服务从 Brave 换成博查：旧密钥删掉，这次调用不发出去
    rig.save_search(Some("bocha"), Some("sk-made-up-bocha-key-0123456789"), false).await.unwrap();
    allow(&rig, id, &t, 0, false).await;
    assert_eq!(rig.tool_event().await["call"]["status"], "running");
    let failed = rig.tool_event().await;
    assert_eq!((&failed["call"]["status"], &failed["call"]["is_error"]), (&json!("failed"), &json!(true)));
    let said = failed["call"]["result"].as_str().unwrap().to_string();
    assert!(said.contains("api.search.brave.com") && said.contains("api.bocha.cn"), "{said}");
    search.nobody_comes().await;
    // 失败结果照常交给模型，模型可以继续回答
    let mut conn = model.next().await;
    let messages = conn.body["messages"].as_array().unwrap();
    assert_eq!(messages[2], json!({ "role": "tool", "tool_call_id": "c0", "content": said }));
    conn.begin().await;
    delta(&mut conn, json!({ "content": "搜索设置改了。" })).await;
    finish(&mut conn, "stop", None).await;
    let done = rig.done(&t["request"]).await;
    assert_eq!((&done["status"], &done["error"]), (&json!("done"), &Value::Null));
    assert_eq!(cmds::get(&rig.app, id).await.unwrap()["messages"][1]["tools"][0]["status"], "failed");

    // 同一家服务换了新密钥：可以用新密钥发，后面的调用也改用它
    let (id_keep, version_keep) = rig.create_tools(pick(None), true).await;
    let t_keep = rig.send(id_keep, None, version_keep, "q").await;
    let mut conn = model.next().await;
    conn.begin().await;
    delta(&mut conn, json!({ "tool_calls": [{ "index": 0, "id": "c2", "function": { "name": "web_search", "arguments": "{\"query\":\"a\"}" } }] })).await;
    finish(&mut conn, "tool_calls", None).await;
    assert_eq!(rig.tool_event().await["call"]["status"], "awaiting");
    let new_key = "sk-made-up-bocha-key-new-9876543210";
    rig.save_search(Some("bocha"), Some(new_key), false).await.unwrap();
    allow(&rig, id_keep, &t_keep, 0, false).await;
    assert_eq!(rig.tool_event().await["call"]["status"], "running");
    let sc = search.next().await;
    assert!(sc.head.starts_with("POST /v1/web-search "), "{}", sc.head);
    assert!(sc.head.to_ascii_lowercase().contains(&format!("authorization: bearer {}", new_key.to_ascii_lowercase())), "{}", sc.head);
    sc.answer("200 OK", &json!({ "data": { "webPages": { "value": [{ "name": "标题", "url": "https://example.com/1", "snippet": "摘要" }] } } }).to_string()).await;
    let done_keep = rig.tool_event().await;
    assert_eq!((&done_keep["call"]["status"], &done_keep["call"]["is_error"]), (&json!("done"), &json!(false)));
    let mut conn = model.next().await;
    conn.begin().await;
    delta(&mut conn, json!({ "content": "好。" })).await;
    finish(&mut conn, "stop", None).await;
    rig.done(&t_keep["request"]).await;

    // 确认框弹着时清掉搜索服务：同样记为失败，不发请求
    let (id2, version2) = rig.create_tools(pick(None), true).await;
    let t2 = rig.send(id2, None, version2, "q").await;
    let mut conn = model.next().await;
    conn.begin().await;
    delta(&mut conn, json!({ "tool_calls": [{ "index": 0, "id": "c1", "function": { "name": "web_search", "arguments": "{\"query\":\"x\"}" } }] })).await;
    finish(&mut conn, "tool_calls", None).await;
    assert_eq!(rig.tool_event().await["call"]["status"], "awaiting");
    rig.save_search(None, None, true).await.unwrap();
    allow(&rig, id2, &t2, 0, false).await;
    assert_eq!(rig.tool_event().await["call"]["status"], "running");
    let failed2 = rig.tool_event().await;
    assert_eq!((&failed2["call"]["status"], &failed2["call"]["is_error"]), (&json!("failed"), &json!(true)));
    assert!(failed2["call"]["result"].as_str().unwrap().contains("www.bing.com"), "{:?}", failed2);
    search.nobody_comes().await;
    let mut conn = model.next().await;
    conn.begin().await;
    delta(&mut conn, json!({ "content": "好。" })).await;
    finish(&mut conn, "stop", None).await;
    rig.done(&t2["request"]).await;
}

/// 带工具的本机 llama.cpp 连着“继续写”两次：继续写的回复的父消息也是助手回复，历史里不能留下末尾两条助手消息
/// （llama.cpp 的 prefill 会报 “Cannot have 2 or more assistant messages at the end of the list.”），合成一条并带上思考。
#[tokio::test]
async fn continuing_twice_with_tools_keeps_one_assistant_prefill() {
    let (mut rig, model, search) = (rig(), Server::new().await, Server::new().await);
    rig.run_local(&model, "llama_cpp");
    rig.search_key("brave", SEARCH_KEY).await;
    rig.search_at(&format!("http://{}", search.addr));
    let (id, version) = rig.create_tools(Some(Pick::Local {}), true).await;
    let t = rig.send(id, None, version, "写一首诗").await;
    let mut conn = model.next_local().await;
    assert!(conn.body["tools"].is_array());
    conn.begin().await;
    delta(&mut conn, json!({ "reasoning_content": "想第一节", "content": "白日" })).await;
    conn.end("length").await;
    let done = rig.done(&t["request"]).await;
    assert_eq!(done["finish_reason"], "length");

    // 第一次继续写：prefill 是唯一的一条末尾助手消息，带它的思考
    let t2 = rig.start(id, t["reply"].as_i64(), done["version"].as_i64().unwrap(), Op::Continue { content: "继续".into() }).await.unwrap();
    let mut conn = model.next_local().await;
    assert_eq!(conn.body["chat_template_kwargs"], json!({ "enable_thinking": false }));
    let messages = conn.body["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 2, "{messages:?}");
    assert_eq!(messages[1], json!({ "role": "assistant", "content": "白日", "reasoning_content": "想第一节" }));
    conn.begin().await;
    delta(&mut conn, json!({ "reasoning_content": "想第二节", "content": "依山" })).await;
    conn.end("length").await;
    let done2 = rig.done(&t2["request"]).await;
    assert_eq!(done2["finish_reason"], "length");

    // 第二次继续写：两条连续的助手回复合成一条 prefill，否则 llama.cpp 会拒绝
    let t3 = rig.start(id, t2["reply"].as_i64(), done2["version"].as_i64().unwrap(), Op::Continue { content: "继续".into() }).await.unwrap();
    let mut conn = model.next_local().await;
    assert_eq!(conn.body["chat_template_kwargs"], json!({ "enable_thinking": false }));
    let messages = conn.body["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 2, "{messages:?}");
    assert_eq!(messages[1], json!({ "role": "assistant", "content": "白日依山", "reasoning_content": "想第一节想第二节" }));
    conn.begin().await;
    delta(&mut conn, json!({ "content": "尽" })).await;
    finish(&mut conn, "stop", None).await;
    let done3 = rig.done(&t3["request"]).await;
    assert_eq!((&done3["status"], &done3["error"]), (&json!("done"), &Value::Null));
}

#[tokio::test]
async fn a_plain_reply_in_a_tool_conversation_keeps_its_round_and_can_be_continued() {
    // 工具开着但模型没调工具：单轮回答，之后“继续写”仍按带工具的格式重建历史
    let (mut rig, model, search) = (rig(), Server::new().await, Server::new().await);
    rig.use_service(format!("http://{}", model.addr));
    rig.search_key("brave", SEARCH_KEY).await;
    rig.search_at(&format!("http://{}", search.addr));
    let (id, version) = rig.create_tools(pick(None), true).await;
    let t = rig.send(id, None, version, "hi").await;
    let mut conn = model.next().await;
    conn.begin().await;
    delta(&mut conn, json!({ "reasoning_content": "think", "content": "half " })).await;
    conn.end("length").await;
    let done = rig.done(&t["request"]).await;
    assert_eq!((&done["status"], &done["finish_reason"]), (&json!("done"), &json!("length")));
    // 继续写（云端服务把“继续”作为一条用户消息），历史按轮带思考
    let t2 = rig.start(id, t["reply"].as_i64(), done["version"].as_i64().unwrap(), Op::Continue { content: "go on".into() }).await.unwrap();
    let mut conn = model.next().await;
    let messages = conn.body["messages"].as_array().unwrap();
    assert_eq!(messages[1], json!({ "role": "assistant", "content": "half ", "reasoning_content": "think" }));
    assert_eq!(messages[2], json!({ "role": "user", "content": "go on" }));
    conn.begin().await;
    delta(&mut conn, json!({ "content": "rest" })).await;
    finish(&mut conn, "stop", None).await;
    let done2 = rig.done(&t2["request"]).await;
    assert_eq!(done2["status"], "done");
    let c = cmds::get(&rig.app, id).await.unwrap();
    assert_eq!(c["messages"].as_array().unwrap().len(), 4);
    let export = cmds::exported(&rig.app, id, Format::Json).await.unwrap();
    let v: Value = serde_json::from_str(&export.1).unwrap();
    assert_eq!(v["version"], 1, "没有工具记录的对话仍是 v1");
}

#[tokio::test]
async fn exported_tool_conversations_are_version_two_with_rounds_and_opaque_fields() {
    let (mut rig, model, search) = (rig(), Server::new().await, Server::new().await);
    rig.use_service(format!("http://{}", model.addr));
    rig.search_key("brave", SEARCH_KEY).await;
    rig.search_at(&format!("http://{}", search.addr));
    let (id, version) = rig.create_tools(pick(None), true).await;
    let t = rig.send(id, None, version, "q").await;
    let mut conn = model.next().await;
    conn.begin().await;
    delta(&mut conn, json!({ "reasoning_content": "r0", "tool_calls": [{ "id": "c0", "function": { "name": "web_search", "arguments": "{\"query\":\"x\"}" }, "extra_content": { "google": { "thought_signature": "sig" } } }] })).await;
    delta(&mut conn, json!({ "encrypted_content": "cipher" })).await;
    finish(&mut conn, "tool_calls", None).await;
    rig.tool_event().await;
    allow(&rig, id, &t, 0, false).await;
    rig.tool_event().await;
    search.next().await.answer("200 OK", &brave_ok()).await;
    rig.tool_event().await;
    let mut conn = model.next().await;
    conn.begin().await;
    delta(&mut conn, json!({ "content": "答" })).await;
    finish(&mut conn, "stop", None).await;
    rig.done(&t["request"]).await;
    let export = cmds::exported(&rig.app, id, Format::Json).await.unwrap().1;
    let v: Value = serde_json::from_str(&export).unwrap();
    assert_eq!(v["version"], 2);
    assert_eq!(v["tool_settings"], json!({ "search": true, "mcp": [] }));
    let reply = v["messages"].as_array().unwrap().iter().find(|m| m["role"] == "assistant").unwrap();
    assert_eq!(reply["rounds"].as_array().unwrap().len(), 2);
    assert_eq!(reply["rounds"][0]["reasoning"], "r0");
    assert_eq!(reply["rounds"][0]["extras"], json!({ "encrypted_content": "cipher" }));
    assert_eq!(reply["tools"][0]["extra"], json!({ "google": { "thought_signature": "sig" } }));
}
/// 真实的本机 llama.cpp（只用 CPU）加一个支持工具的小模型：跑一轮“请求 → 模型调 web_search → 确认 → 执行 → 结果回传 → 再请求”。
/// 默认忽略；设置 PLINTH_TEST_LLAMA_URL=http://127.0.0.1:18099 后运行：
/// cargo test -p plinth-desktop --lib -- real::chats::tests::tools::real_llama_cpp_tool_round --ignored --nocapture
#[tokio::test]
#[ignore = "needs a local llama-server with a tool-capable model (PLINTH_TEST_LLAMA_URL)"]
async fn real_llama_cpp_tool_round() {
    let url = std::env::var("PLINTH_TEST_LLAMA_URL").expect("set PLINTH_TEST_LLAMA_URL to a local llama-server");
    let (mut rig, search) = (rig(), Server::new().await);
    rig.use_service(format!("{}/v1", url.trim_end_matches('/')));
    rig.search_key("brave", SEARCH_KEY).await;
    rig.search_at(&format!("http://{}", search.addr));
    let settings = Own {
        system_prompt: Some("You can call the web_search tool. When the user asks you to search, call web_search first.".into()),
        params: Some(Default::default()),
        assistant: None,
        ..Own::default()
    };
    let c = cmds::create(
        &rig.app,
        CreateReq { title: "real".into(), target: pick(None), temporary: false, settings: Some(own_json(&settings)), tools: Some(ToolsChoice { search: true, mcp: vec![] }) },
    )
    .await
    .unwrap();
    let (id, version) = (ConversationId(c["id"].as_i64().unwrap()), c["version"].as_i64().unwrap());
    let t = rig.send(id, None, version, "Please call web_search with the query \"rust programming language\", then tell me one fact from the results.").await;
    let search_task = tokio::spawn(async move {
        for _ in 0..4 {
            let conn = search.next().await;
            let _ = conn.answer("200 OK", &brave_ok()).await;
        }
    });
    let mut asked = false;
    let done = loop {
        let (name, v) = timeout(Duration::from_secs(240), rig.event()).await.expect("the real model finishes");
        if name == "chat://tool" && v["call"]["status"] == "awaiting" {
            asked = true;
            cmds::decide(&rig.app, DecideReq { id, request: t["request"].as_str().unwrap().into(), seq: v["call"]["seq"].as_i64().unwrap(), allow: true, remember: false })
                .unwrap();
        }
        if name == "chat://delta" && v["id"] == t["request"] && v["done"] == true {
            break v;
        }
    };
    search_task.abort();
    assert!(asked, "the real model should call web_search: {done}");
    assert_eq!((&done["status"], &done["error"]), (&json!("done"), &Value::Null), "{done}");
    let c = cmds::get(&rig.app, id).await.unwrap();
    let reply = &c["messages"][1];
    assert_eq!((&reply["tools"][0]["status"], &reply["tools"][0]["is_error"]), (&json!("done"), &json!(false)));
    assert!(!reply["content"].as_str().unwrap().trim().is_empty());
    println!("real llama.cpp answer: {}", reply["content"]);
}

#[tokio::test]
async fn unindexed_complete_tool_calls_in_separate_deltas_stay_separate() {
    let (mut rig, model, search) = (rig(), Server::new().await, Server::new().await);
    rig.use_service(format!("http://{}", model.addr));
    rig.search_key("brave", SEARCH_KEY).await;
    rig.search_at(&format!("http://{}", search.addr));
    let (id, version) = rig.create_tools(pick(None), true).await;
    let t = rig.send(id, None, version, "q").await;
    let mut conn = model.next().await;
    conn.begin().await;
    // 没有 index，两个完整的调用分在两个只有一项的分片里
    delta(&mut conn, json!({ "tool_calls": [{ "id": "c0", "type": "function", "function": { "name": "web_search", "arguments": "{\"query\":\"a\"}" } }] })).await;
    delta(&mut conn, json!({ "tool_calls": [{ "id": "c1", "type": "function", "function": { "name": "web_search", "arguments": "{\"query\":\"b\"}" } }] })).await;
    finish(&mut conn, "tool_calls", None).await;
    let first = rig.tool_event().await;
    assert_eq!((&first["call"]["seq"], &first["call"]["call_id"], &first["call"]["arguments"]), (&json!(0), &json!("c0"), &json!("{\"query\":\"a\"}")));
    allow(&rig, id, &t, 0, false).await;
    assert_eq!(rig.tool_event().await["call"]["status"], "running");
    search.next().await.answer("200 OK", &brave_ok()).await;
    assert_eq!(rig.tool_event().await["call"]["status"], "done");
    let second = rig.tool_event().await;
    assert_eq!((&second["call"]["seq"], &second["call"]["call_id"], &second["call"]["status"]), (&json!(1), &json!("c1"), &json!("awaiting")));
    assert_eq!(second["call"]["arguments"], "{\"query\":\"b\"}");
    allow(&rig, id, &t, 1, false).await;
    assert_eq!(rig.tool_event().await["call"]["status"], "running");
    search.next().await.answer("200 OK", &brave_ok()).await;
    assert_eq!(rig.tool_event().await["call"]["status"], "done");
    let mut conn = model.next().await;
    let messages = conn.body["messages"].as_array().unwrap();
    let assistant = messages.iter().find(|m| m["role"] == "assistant").unwrap();
    let calls = assistant["tool_calls"].as_array().unwrap();
    assert_eq!(calls.len(), 2, "{assistant}");
    assert_eq!((&calls[0]["id"], &calls[0]["function"]["name"], &calls[0]["function"]["arguments"]), (&json!("c0"), &json!("web_search"), &json!("{\"query\":\"a\"}")));
    assert_eq!((&calls[1]["id"], &calls[1]["function"]["name"], &calls[1]["function"]["arguments"]), (&json!("c1"), &json!("web_search"), &json!("{\"query\":\"b\"}")));
    conn.begin().await;
    delta(&mut conn, json!({ "content": "ok" })).await;
    finish(&mut conn, "stop", None).await;
    let done = rig.done(&t["request"]).await;
    assert_eq!(done["status"], "done");
    let c = cmds::get(&rig.app, id).await.unwrap();
    let tools = c["messages"][1]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 2);
    assert!(tools.iter().all(|t| t["status"] == "done"));
}

#[tokio::test]
async fn imported_messages_drop_opaque_fields_but_fresh_replies_keep_theirs() {
    let (mut rig, model, search) = (rig(), Server::new().await, Server::new().await);
    rig.use_service(format!("http://{}", model.addr));
    rig.search_key("brave", SEARCH_KEY).await;
    rig.search_at(&format!("http://{}", search.addr));
    let (id, version) = rig.create_tools(pick(None), true).await;
    let t = rig.send(id, None, version, "old").await;
    let mut conn = model.next().await;
    conn.begin().await;
    delta(&mut conn, json!({ "tool_calls": [{ "id": "old_call", "function": { "name": "web_search", "arguments": "{\"query\":\"old\"}" }, "extra_content": { "google": { "thought_signature": "sig-old" } } }] })).await;
    delta(&mut conn, json!({ "encrypted_content": "cipher-old" })).await;
    finish(&mut conn, "tool_calls", None).await;
    rig.tool_event().await;
    allow(&rig, id, &t, 0, false).await;
    rig.tool_event().await;
    search.next().await.answer("200 OK", &brave_ok()).await;
    rig.tool_event().await;
    let mut conn = model.next().await;
    conn.begin().await;
    delta(&mut conn, json!({ "content": "old answer" })).await;
    finish(&mut conn, "stop", None).await;
    rig.done(&t["request"]).await;

    let store = rig.store().await;
    // 导出文件里对话级的 target 为空、消息自己的 target 保留：导入后 imported_target 也是空，不能靠它判断来源
    let mut exported: Value = serde_json::from_str(&store.export_json(id).unwrap()).unwrap();
    exported["target"] = Value::Null;
    let bytes = exported.to_string().into_bytes();
    let imported = store.import_json(&bytes).unwrap();
    assert!(imported.target.is_none() && imported.imported_target.is_none());
    assert!(!store.imported_message_ids(imported.id).unwrap().is_empty());
    // 选回同一个服务/模型（消息的 target 会与当前目标相同），打开工具
    let v = cmds::set_target(&rig.app, imported.id, Pick::Service { key_ref: "ref-1".into(), model: None }).await.unwrap()["version"].as_i64().unwrap();
    let v = cmds::set_tools(&rig.app, imported.id, ToolsChoice { search: true, mcp: vec![] }).await.unwrap()["version"].as_i64().unwrap();
    assert!(v > 0);
    let leaf = imported.current_leaf.unwrap();
    let t2 = rig.send(imported.id, Some(leaf.0), v, "new").await;
    let mut conn = model.next().await;
    let messages = conn.body["messages"].as_array().unwrap();
    let old = messages.iter().find(|m| m["role"] == "assistant" && m["tool_calls"][0]["id"] == "old_call").unwrap();
    assert!(old.get("encrypted_content").is_none() && old["tool_calls"][0].get("extra_content").is_none(), "imported opaque fields must not go back: {old}");
    conn.begin().await;
    delta(&mut conn, json!({ "tool_calls": [{ "id": "new_call", "function": { "name": "web_search", "arguments": "{\"query\":\"new\"}" }, "extra_content": { "google": { "thought_signature": "sig-new" } } }] })).await;
    delta(&mut conn, json!({ "encrypted_content": "cipher-new" })).await;
    finish(&mut conn, "tool_calls", None).await;
    rig.tool_event().await;
    allow(&rig, imported.id, &t2, 0, false).await;
    rig.tool_event().await;
    search.next().await.answer("200 OK", &brave_ok()).await;
    rig.tool_event().await;
    let mut conn = model.next().await;
    let messages = conn.body["messages"].as_array().unwrap();
    let old = messages.iter().find(|m| m["role"] == "assistant" && m["tool_calls"][0]["id"] == "old_call").unwrap();
    assert!(old.get("encrypted_content").is_none() && old["tool_calls"][0].get("extra_content").is_none());
    let fresh = messages.iter().find(|m| m["role"] == "assistant" && m["tool_calls"][0]["id"] == "new_call").unwrap();
    assert_eq!(fresh["encrypted_content"], "cipher-new");
    assert_eq!(fresh["tool_calls"][0]["extra_content"], json!({ "google": { "thought_signature": "sig-new" } }));
    conn.begin().await;
    delta(&mut conn, json!({ "content": "new answer" })).await;
    finish(&mut conn, "stop", None).await;
    let done = rig.done(&t2["request"]).await;
    assert_eq!(done["status"], "done");
    // 再下一句：新回复的不透明字段仍然保留，导入的旧回复仍不带
    let t3 = rig.send(imported.id, Some(t2["reply"].as_i64().unwrap()), done["version"].as_i64().unwrap(), "third").await;
    let mut conn = model.next().await;
    let messages = conn.body["messages"].as_array().unwrap();
    let old = messages.iter().find(|m| m["role"] == "assistant" && m["tool_calls"][0]["id"] == "old_call").unwrap();
    assert!(old.get("encrypted_content").is_none() && old["tool_calls"][0].get("extra_content").is_none());
    let fresh = messages.iter().find(|m| m["role"] == "assistant" && m["tool_calls"][0]["id"] == "new_call").unwrap();
    assert_eq!(fresh["encrypted_content"], "cipher-new");
    assert_eq!(fresh["tool_calls"][0]["extra_content"], json!({ "google": { "thought_signature": "sig-new" } }));
    conn.begin().await;
    delta(&mut conn, json!({ "content": "end" })).await;
    finish(&mut conn, "stop", None).await;
    rig.done(&t3["request"]).await;
}

#[tokio::test]
async fn a_tool_only_reply_is_carried_in_later_history() {
    let (mut rig, model, search) = (rig(), Server::new().await, Server::new().await);
    rig.use_service(format!("http://{}", model.addr));
    rig.search_key("brave", SEARCH_KEY).await;
    rig.search_at(&format!("http://{}", search.addr));
    let (id, version) = rig.create_tools(pick(None), true).await;
    let t = rig.send(id, None, version, "q").await;
    let mut conn = model.next().await;
    conn.begin().await;
    // 模型只调工具，没有正文；停在确认框
    delta(&mut conn, json!({ "tool_calls": [{ "index": 0, "id": "only", "function": { "name": "web_search", "arguments": "{\"query\":\"a\"}" } }] })).await;
    finish(&mut conn, "tool_calls", None).await;
    assert_eq!(rig.tool_event().await["call"]["status"], "awaiting");
    rig.app.chats.stop(t["request"].as_str().unwrap());
    assert_eq!(rig.tool_event().await["call"]["status"], "stopped");
    let done = rig.done(&t["request"]).await;
    assert_eq!(done["status"], "stopped");
    assert!(done["version"].is_i64());
    // 下一句：只有工具调用的助手消息仍在历史里，带一条“没有执行”
    let t2 = rig.send(id, Some(t["reply"].as_i64().unwrap()), done["version"].as_i64().unwrap(), "next").await;
    let mut conn = model.next().await;
    let messages = conn.body["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 4, "{messages:?}");
    assert_eq!((&messages[1]["role"], &messages[1]["content"], &messages[1]["tool_calls"][0]["id"]), (&json!("assistant"), &json!(""), &json!("only")));
    assert_eq!(messages[2], json!({ "role": "tool", "tool_call_id": "only", "content": "这次调用没有执行：用户停止了回答。" }));
    conn.begin().await;
    delta(&mut conn, json!({ "content": "ok" })).await;
    finish(&mut conn, "stop", None).await;
    rig.done(&t2["request"]).await;
    search.nobody_comes().await;
}

#[tokio::test]
async fn a_conversation_with_no_key_searches_through_the_browser_fallback() {
    let (mut rig, model, search) = (rig(), Server::new().await, Server::new().await);
    rig.use_service(format!("http://{}", model.addr));
    rig.search_at(&format!("http://{}", search.addr));
    let (id, version) = rig.create_tools(pick(None), true).await;
    let t = rig.send(id, None, version, "今天天气").await;
    let mut conn = model.next().await;
    assert_eq!(conn.body["tools"][0]["function"]["name"], "web_search", "no key still offers web_search");
    conn.begin().await;
    delta(&mut conn, json!({ "tool_calls": [{ "index": 0, "id": "c0", "function": { "name": "web_search", "arguments": "{\"query\":\"北京 天气\"}" } }] })).await;
    finish(&mut conn, "tool_calls", None).await;
    let waiting = rig.tool_event().await;
    assert_eq!(waiting["call"]["status"], "awaiting");
    allow(&rig, id, &t, 0, false).await;
    rig.tool_event().await;
    let sc = search.next().await;
    assert!(sc.head.starts_with("GET /?q="), "auto browser fallback requests Bing directly when a test base is given: {}", sc.head);
    assert!(sc.head.to_ascii_lowercase().contains("user-agent:"), "{}", sc.head);
    sc.answer("200 OK", r#"<ol id="b_results"><li class="b_algo"><h2><a href="https://example.com/w">天气结果</a></h2><p>晴</p></li></ol>"#).await;
    let done_tool = rig.tool_event().await;
    assert_eq!((&done_tool["call"]["status"], &done_tool["call"]["is_error"]), (&json!("done"), &json!(false)));
    assert!(done_tool["call"]["result"].as_str().unwrap().contains("1. 天气结果\n   https://example.com/w\n   晴"));
    let mut conn = model.next().await;
    conn.begin().await;
    delta(&mut conn, json!({ "content": "晴。" })).await;
    finish(&mut conn, "stop", None).await;
    let done = rig.done(&t["request"]).await;
    assert_eq!(done["status"], "done");
}

#[tokio::test]
async fn an_unreadable_search_store_is_unavailable_not_switched_to_auto() {
    let rig = rig();
    rig.search_key("brave", SEARCH_KEY).await;
    rig.app.chats.search_secrets.fail_reads.store(true, std::sync::atomic::Ordering::SeqCst);
    assert!(rig.app.chats.search_config().await.is_none(), "a failed credential read must not silently become Auto browser search");
}
