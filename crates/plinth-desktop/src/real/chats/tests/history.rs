//! 历史重建规则（各家思考字段、不透明字段只回同一目标）和搜索服务的响应格式。

use super::*;
use super::super::own::Own;
use super::super::tools::{self, History};
use plinth_chatstore::{ChatStore, ConversationId, Finish, MessageId, MessageRound, NewConversation, ReasoningField, RequestPath, Status, Target, TargetKind, ToolStatus, TurnOp, TurnRequest};
use std::collections::HashSet;

fn cloud_target(host: &str, model: &str) -> Target {
    Target { kind: TargetKind::Service, service_id: Some("ref-1".into()), model: model.into(), instance_alias: None, host: Some(host.into()) }
}

struct HistoryFixture {
    _dir: tempfile::TempDir,
    store: ChatStore,
    conversation: ConversationId,
    reply: MessageId,
    path: RequestPath,
}

/// 一条带两轮和一次工具调用的助手回复，后面跟着用户的新问题。
fn history_fixture(stored: Target, reasoning_field: ReasoningField, with_rounds: bool) -> HistoryFixture {
    let dir = tempfile::tempdir().unwrap();
    let (store, _) = ChatStore::open(dir.path()).unwrap();
    let c = store.create(NewConversation { title: "t".into(), target: Some(stored), settings: Value::Null }).unwrap().id;
    let t = store.begin_turn(TurnRequest { conversation: c, parent: None, expected_version: 1, op: TurnOp::Send { content: "q".into(), files: vec![] } }).unwrap();
    if with_rounds {
        store
            .save_round(t.reply, &MessageRound { round: 0, at: 0, reasoning: "think0".into(), reasoning_field, extras: Some(json!({ "encrypted_content": "cipher0" })) })
            .unwrap();
        store.save_round(t.reply, &MessageRound { round: 1, at: 5, reasoning: String::new(), reasoning_field, extras: None }).unwrap();
    }
    if with_rounds {
        store
            .add_tool_call(
                t.reply,
                &plinth_chatstore::ToolCall {
                    seq: 0,
                    round: 0,
                    at: 0,
                    call_id: "call_0".into(),
                    server: "search".into(),
                    tool: "web_search".into(),
                    function_name: "web_search".into(),
                    arguments: "{\"query\":\"x\"}".into(),
                    status: ToolStatus::Done,
                    result: Some("结果".into()),
                    is_error: false,
                    ms: Some(3),
                    extra: Some(json!({ "google": { "thought_signature": "sig0" } })),
                },
            )
            .unwrap();
    }
    if with_rounds {
        store.finish(t.reply, Finish { status: Status::Done, content: Some("part0part1".into()), thinking: Some("think0".into()), ..Finish::new(Status::Done) }).unwrap();
    } else {
        // 一条旧回复没有轮次行：正文和思考整条算一轮。
        store.finish(t.reply, Finish { status: Status::Done, content: Some("part0part1".into()), thinking: Some("legacy think".into()), ..Finish::new(Status::Done) }).unwrap();
    }
    let version = store.get(c).unwrap().version;
    let t2 = store.begin_turn(TurnRequest { conversation: c, parent: Some(t.reply), expected_version: version, op: TurnOp::Send { content: "next".into(), files: vec![] } }).unwrap();
    HistoryFixture { _dir: dir, store, conversation: c, reply: t.reply, path: t2.request }
}

impl HistoryFixture {
    fn messages(&self, current: Target, local: bool, imported: bool) -> Vec<Value> {
        let imported = if imported { HashSet::from([self.reply]) } else { HashSet::new() };
        let history = History { target: current, local, imported };
        tools::messages(&self.store, self.conversation, &self.path, None, &Own::default(), &history).unwrap()
    }
}

fn assistants(messages: &[Value]) -> Vec<&Value> {
    messages.iter().filter(|m| m["role"] == "assistant").collect()
}

#[test]
fn history_sends_thinking_by_host_rules_and_opaque_fields_only_for_the_same_target() {
    let stored = cloud_target("api.deepseek.com", "deepseek-reasoner");
    let fixture = history_fixture(stored.clone(), ReasoningField::ReasoningContent, true);

    // 本机引擎：有思考才带 reasoning_content，空的不带；不透明字段不带
    let local_target = Target { kind: TargetKind::Local, service_id: None, model: "m".into(), instance_alias: Some("m".into()), host: None };
    let local = fixture.messages(local_target, true, false);
    let local_assistants = assistants(&local);
    assert_eq!(local_assistants.len(), 2);
    assert_eq!(local_assistants[0]["reasoning_content"], "think0");
    assert!(local_assistants[1].get("reasoning_content").is_none());
    assert!(local_assistants[0].get("encrypted_content").is_none() && local_assistants[0]["tool_calls"][0].get("extra_content").is_none());
    assert_eq!(local[2], json!({ "role": "tool", "tool_call_id": "call_0", "content": "结果" }));
    assert_eq!(local[1]["content"], "part0");
    assert_eq!(local_assistants[1]["content"], "part1");

    // 严格要求的主机（同目标）：每一轮都带 reasoning_content，缺的写 ""；不透明字段原样放回
    let strict = fixture.messages(stored.clone(), false, false);
    let strict_assistants = assistants(&strict);
    assert_eq!(strict_assistants[0]["reasoning_content"], "think0");
    assert_eq!(strict_assistants[1]["reasoning_content"], "");
    assert_eq!(strict_assistants[0]["encrypted_content"], "cipher0");
    assert_eq!(strict_assistants[0]["tool_calls"][0]["extra_content"], json!({ "google": { "thought_signature": "sig0" } }));
    assert_eq!(strict[2]["content"], "结果");

    // 其他严格要求的主机（这里换了目标）：每条仍带 reasoning_content，但不透明字段不跨目标
    for host in ["api.moonshot.cn", "api.moonshot.ai", "dashscope.aliyuncs.com", "x.maas.aliyuncs.com", "open.bigmodel.cn", "api.z.ai"] {
        let other = fixture.messages(cloud_target(host, "m"), false, false);
        let list = assistants(&other);
        assert_eq!((list[0]["reasoning_content"].as_str(), list[1]["reasoning_content"].as_str()), (Some("think0"), Some("")), "{host}");
        assert!(list[0].get("encrypted_content").is_none() && list[0]["tool_calls"][0].get("extra_content").is_none(), "{host}");
    }

    // 导入的对话：导入消息的不透明字段一律不回传，纯文本思考照旧；导入后新写的回复（不在集合里）仍可带
    let imported = fixture.messages(stored.clone(), false, true);
    let list = assistants(&imported);
    assert_eq!(list[0]["reasoning_content"], "think0");
    assert!(list[0].get("encrypted_content").is_none() && list[0]["tool_calls"][0].get("extra_content").is_none());
    let fresh = History { target: stored.clone(), local: false, imported: HashSet::from([MessageId(999_999)]) };
    let fresh_messages = tools::messages(&fixture.store, fixture.conversation, &fixture.path, None, &Own::default(), &fresh).unwrap();
    let fresh_list = assistants(&fresh_messages);
    assert_eq!(fresh_list[0]["encrypted_content"], "cipher0");
    assert_eq!(fresh_list[0]["tool_calls"][0]["extra_content"], json!({ "google": { "thought_signature": "sig0" } }));

    // Gemini：不要 reasoning_content；同目标时带不透明字段
    let gemini_target = cloud_target("generativelanguage.googleapis.com", "gemini-3");
    let gemini_fixture = history_fixture(gemini_target.clone(), ReasoningField::ReasoningContent, true);
    let same = gemini_fixture.messages(gemini_target.clone(), false, false);
    let same_list = assistants(&same);
    assert!(same_list[0].get("reasoning_content").is_none() && same_list[1].get("reasoning_content").is_none());
    assert_eq!(same_list[0]["encrypted_content"], "cipher0");
    assert_eq!(same_list[0]["tool_calls"][0]["extra_content"], json!({ "google": { "thought_signature": "sig0" } }));
    // 换了模型就不是同一目标：全不带
    let changed = gemini_fixture.messages(cloud_target("generativelanguage.googleapis.com", "gemini-3-pro"), false, false);
    let changed_list = assistants(&changed);
    assert!(changed_list[0].get("encrypted_content").is_none() && changed_list[0]["tool_calls"][0].get("extra_content").is_none());

    // 其他 BYOK 主机：同目标、有思考时用存下的字段名；没有就不带（不塞空字符串）
    let other_target = cloud_target("api.example.com", "m");
    let other_fixture = history_fixture(other_target.clone(), ReasoningField::Reasoning, true);
    let same = other_fixture.messages(other_target.clone(), false, false);
    let same_list = assistants(&same);
    assert_eq!(same_list[0]["reasoning"], "think0");
    assert!(same_list[0].get("reasoning_content").is_none());
    assert!(same_list[1].get("reasoning").is_none());
    assert_eq!(same_list[0]["encrypted_content"], "cipher0");
    let elsewhere = other_fixture.messages(cloud_target("api.example.com", "other-model"), false, false);
    let elsewhere_list = assistants(&elsewhere);
    assert!(elsewhere_list[0].get("reasoning").is_none() && elsewhere_list[0].get("reasoning_content").is_none());
    assert!(elsewhere_list[0].get("encrypted_content").is_none() && elsewhere_list[0]["tool_calls"][0].get("extra_content").is_none());
}

#[test]
fn legacy_replies_without_rounds_fall_back_to_one_round_with_thinking() {
    let stored = cloud_target("api.deepseek.com", "deepseek-reasoner");
    let fixture = history_fixture(stored.clone(), ReasoningField::ReasoningContent, false);
    let strict = fixture.messages(stored.clone(), false, false);
    let list = assistants(&strict);
    assert_eq!(list.len(), 1);
    assert_eq!((list[0]["content"].as_str(), list[0]["reasoning_content"].as_str()), (Some("part0part1"), Some("legacy think")));
    let gemini_fixture = history_fixture(cloud_target("generativelanguage.googleapis.com", "g"), ReasoningField::ReasoningContent, false);
    let gemini_messages = gemini_fixture.messages(cloud_target("generativelanguage.googleapis.com", "g"), false, false);
    let gemini = assistants(&gemini_messages);
    assert!(gemini[0].get("reasoning_content").is_none());
    let local_fixture = history_fixture(stored, ReasoningField::ReasoningContent, false);
    let local_target = Target { kind: TargetKind::Local, service_id: None, model: "m".into(), instance_alias: Some("m".into()), host: None };
    let local_messages = local_fixture.messages(local_target, true, false);
    let local = assistants(&local_messages);
    assert_eq!(local[0]["reasoning_content"], "legacy think");
}

fn search_config(provider: super::super::search::Provider, key: &str) -> super::super::search::Config {
    super::super::search::Config { provider, key: key.into() }
}

#[tokio::test]
async fn search_errors_drop_the_key_keep_the_query_out_and_ignore_redirects() {
    use super::super::search::{self, Provider};
    let server = Server::new().await;
    let base = format!("http://{}", server.addr);
    let key = "secret-search-key-987654321";
    let config = search_config(Provider::Brave, key);
    let query = "very private query 中文";
    // 429，回答里回显了密钥
    let said = format!("{{\"error\":{{\"message\":\"rate limited for {key}\"}}}}");
    let answered = async {
        let conn = server.next().await;
        assert!(conn.head.starts_with("GET /res/v1/web/search?"));
        conn.answer("429 Too Many Requests", &said).await;
    };
    let (_, got) = tokio::join!(answered, search::run(&None, &config, query, Some(&base), Duration::from_secs(5)));
    let failure = got.unwrap_err();
    assert!(failure.message.contains("<secret>") && !failure.message.contains(key), "{}", failure.message);
    assert!(failure.message.contains("429"));
    assert_eq!(failure.log, "search: api.search.brave.com returned HTTP 429");
    assert!(!failure.log.contains(key) && !failure.log.contains("very private") && !failure.log.contains("中文"));
    // 302 不跟随
    let redirect = async {
        let mut conn = server.next().await;
        conn.raw(&format!("HTTP/1.1 302 Found\r\nLocation: {}/elsewhere\r\nContent-Length: 0\r\n\r\n", server.addr)).await;
    };
    let (_, got) = tokio::join!(redirect, search::run(&None, &config, query, Some(&base), Duration::from_secs(5)));
    let failure = got.unwrap_err();
    assert!(failure.message.contains("跳转"), "{}", failure.message);
    assert_eq!(failure.log, "search: api.search.brave.com redirected with 302");
    server.nobody_comes().await;
    // 超过 8 MB
    let huge = format!("{{\"web\":{{\"results\":[{{\"title\":\"{}\"}}]}}}}", "x".repeat(search::MAX_BODY));
    let answered = async {
        let conn = server.next().await;
        conn.answer("200 OK", &huge).await;
    };
    let (_, got) = tokio::join!(answered, search::run(&None, &config, query, Some(&base), Duration::from_secs(5)));
    let failure = got.unwrap_err();
    assert_eq!(failure.message, "搜索服务返回超过 8 MB，已停止读取");
    assert!(failure.log.contains("over 8 MB"));
    // 不是 JSON
    let answered = async {
        let conn = server.next().await;
        conn.answer("200 OK", "<html>no</html>").await;
    };
    let (_, got) = tokio::join!(answered, search::run(&None, &config, query, Some(&base), Duration::from_secs(5)));
    assert!(got.unwrap_err().message.contains("无法读取"));
}

#[tokio::test]
async fn bocha_accepts_both_response_shapes_and_empty_results_say_so() {
    use super::super::search::{self, Provider};
    let server = Server::new().await;
    let base = format!("http://{}", server.addr);
    let config = search_config(Provider::Bocha, "bocha-key");
    // 不带 data 外壳
    let body = json!({ "webPages": { "value": [
        { "name": "第一条", "url": "https://a.cn/1", "snippet": "短摘要", "summary": "" },
        { "name": "第二条", "url": "https://a.cn/2", "snippet": "短的", "summary": "完整摘要" }
    ] } }).to_string();
    let answered = async {
        let conn = server.next().await;
        assert!(conn.head.starts_with("POST /v1/web-search "));
        assert!(conn.head.to_ascii_lowercase().contains("authorization: bearer bocha-key"));
        assert_eq!(conn.body, json!({ "query": "中文 查询", "count": 10, "summary": true }));
        conn.answer("200 OK", &body).await;
    };
    let (_, got) = tokio::join!(answered, search::run(&None, &config, "中文 查询", Some(&base), Duration::from_secs(5)));
    let text = got.unwrap();
    assert_eq!(text.trim_end(), "1. 第一条\n   https://a.cn/1\n   短摘要\n2. 第二条\n   https://a.cn/2\n   完整摘要");
    // 空结果
    let answered = async {
        let conn = server.next().await;
        conn.answer("200 OK", &json!({ "data": { "webPages": { "value": [] } } }).to_string()).await;
    };
    let (_, got) = tokio::join!(answered, search::run(&None, &config, "没有", Some(&base), Duration::from_secs(5)));
    assert_eq!(got.unwrap(), "没有找到相关结果。");
    // Brave 空结果
    let config = search_config(Provider::Brave, "brave-key");
    let answered = async {
        let conn = server.next().await;
        conn.answer("200 OK", &json!({ "web": { "results": [] } }).to_string()).await;
    };
    let (_, got) = tokio::join!(answered, search::run(&None, &config, "none", Some(&base), Duration::from_secs(5)));
    assert_eq!(got.unwrap(), "没有找到相关结果。");
}
