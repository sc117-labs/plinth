//! The system prompt and the parameters of a conversation.

use super::{super::own::*, *};

fn own(v: Value) -> Own {
    serde_json::from_value(v).unwrap()
}

impl Rig {
    async fn create_with(&self, target: Option<Pick>, settings: Value) -> (ConversationId, i64) {
        let c = cmds::create(&self.app, CreateReq { title: "t".into(), target, temporary: false, settings: Some(own_json(&own(settings))), tools: None }).await.unwrap();
        (ConversationId(c["id"].as_i64().unwrap()), c["version"].as_i64().unwrap())
    }
}

/// The whole body is compared, so nothing is sent that was not filled in.
#[tokio::test]
async fn a_conversation_sends_its_own_prompt_and_parameters_and_nothing_else() {
    let (mut rig, server) = (rig(), Server::new().await);
    rig.use_service(format!("http://{}", server.addr));
    rig.run_local(&server, "llama_cpp");
    // what the settings say is for conversations without parameters of their own
    rig.app.settings.lock().unwrap().chat = plinth_runtime::settings::ChatSettings { max_tokens: Some(77), thinking: Some(false) };
    let all = json!({ "max_tokens": 900, "thinking": true, "temperature": 0.7, "top_p": 0.9, "top_k": 0, "min_p": 0.05 });
    for local in [true, false] {
        for full in [true, false] {
            let target = if local { Some(Pick::Local {}) } else { pick(None) };
            let settings = if full { json!({ "system_prompt": "be brief", "params": all, "assistant": { "id": "a", "name": "n" } }) } else { json!({ "system_prompt": " \n", "params": {} }) };
            let (id, version) = rig.create_with(target, settings).await;
            let t = rig.send(id, None, version, "hi").await;
            let conn = if local { server.next_local().await } else { server.next().await };
            let mut want = json!({ "model": if local { "m" } else { "model-a" }, "stream": true, "stream_options": { "include_usage": true }, "messages": [{ "role": "user", "content": "hi" }] });
            if full {
                want["messages"] = json!([{ "role": "system", "content": "be brief" }, { "role": "user", "content": "hi" }]);
                for name in ["max_tokens", "temperature", "top_p", "top_k", "min_p"] {
                    want[name] = all[name].clone();
                }
                if local {
                    want["chat_template_kwargs"] = json!({ "enable_thinking": true });
                }
            }
            assert_eq!(conn.body, want, "local {local}, full {full}");
            conn.notes("ok").await;
            rig.done(&t["request"]).await;
        }
    }
}

/// It was made before there were parameters of its own: thinking that the user had switched off does not come back.
#[tokio::test]
async fn an_older_conversation_goes_on_with_what_the_settings_say() {
    let rig = rig();
    let old = Own::read(&json!({}));
    assert_eq!(old.params(&rig.app), Params::default());
    rig.app.settings.lock().unwrap().chat = plinth_runtime::settings::ChatSettings { max_tokens: Some(77), thinking: Some(false) };
    assert_eq!(json!(old.params(&rig.app)), json!({ "max_tokens": 77, "thinking": false }));
    // once saved it has its own, even when all of them are empty
    let saved = Own::read(&own(json!({})).json());
    assert_eq!(saved.params(&rig.app), Params::default());
    // "no thinking unless asked" is for other programs
    rig.app.settings.lock().unwrap().api.thinking_off_by_default = true;
    assert_eq!(saved.params(&rig.app).thinking, Some(true));
    assert_eq!(old.params(&rig.app).thinking, Some(false), "what the user chose stands");
}

#[tokio::test]
async fn the_prompt_and_the_notes_are_one_message_and_the_prompt_takes_its_room() {
    let (mut rig, server) = (rig(), Server::new().await);
    rig.run_local(&server, "llama_cpp");
    rig.app.instance.lock().unwrap().ctx = 1536;
    let (id, _) = rig.create_with(Some(Pick::Local {}), json!({ "system_prompt": "be brief", "params": { "temperature": 2.0 } })).await;
    let (ids, version) = rig.fill(id, None, &[("q1", Some("a1")), ("q2", Some("a2"))]).await;
    let leaf = ids[1].1;
    let t = rig.compact(id, leaf, version, 0).await.unwrap();
    let conn = server.next_local().await;
    assert!(!conn.body.to_string().contains("be brief") && conn.body.get("temperature").is_none(), "{}", conn.body);
    conn.notes("they spoke").await;
    let version = rig.compacted(&t["request"]).await.0["version"].as_i64().unwrap();
    let t = rig.send(id, Some(leaf.0), version, "q3").await;
    let conn = server.next_local().await;
    assert_eq!(conn.contents(), pairs([("system", &format!("be brief\n\n{NOTES}\nthey spoke")), ("user", "q2"), ("assistant", "a2"), ("user", "q3")]));
    conn.notes("a3").await;
    rig.done(&t["request"]).await;

    // nothing is left beside this prompt, so notes would not help
    let (id, _) = rig.create_with(Some(Pick::Local {}), json!({ "system_prompt": "p".repeat(4200) })).await;
    let (ids, version) = rig.fill(id, None, &[("q1", Some("a1")), ("q2", Some("a2"))]).await;
    assert_eq!(code(rig.compact(id, ids[1].1, version, 0).await), Code::ChatCompactSpace);
}

/// An import can say anything. What cannot be read is left out, and the conversation can be used.
#[test]
fn settings_that_cannot_be_read_do_not_stand_in_the_way() {
    let read = Own::read(&json!({ "system_prompt": 5, "params": { "temperature": "hot", "top_p": 0.5, "max_tokens": 0, "new": 1 }, "assistant": "x", "newer": {} }));
    assert_eq!(json!(read), json!({ "params": { "top_p": 0.5 } }));
    // the page is told
    assert!(serde_json::from_value::<Own>(json!({ "params": { "tempratur": 1 } })).is_err());
}

/// The user sees which parameter it was. The words can have the conversation in them, and the log goes into reports.
#[tokio::test]
async fn the_words_of_an_engine_are_shown_and_not_logged() {
    let (mut rig, server) = (rig(), Server::new().await);
    rig.run_local(&server, "llama_cpp");
    let body = json!({ "error": { "message": "min_p: not with this model", "code": 400 } }).to_string();
    for (status, answer) in [("400 Bad", body.clone()), ("200 OK", format!("data: {body}\n\n"))] {
        let (id, version) = rig.create(Some(Pick::Local {})).await;
        let t = rig.send(id, None, version, "hi").await;
        server.next_local().await.answer(status, &answer).await;
        let error = rig.done(&t["request"]).await["error"].clone();
        assert_eq!((&error["code"], &error["params"]), (&json!("chat_engine_refused"), &json!({ "status": 400, "said": "min_p: not with this model" })));
    }
    let log = rig.log.lock().unwrap().join("\n");
    assert!(log.contains("400") && !log.contains("min_p"), "{log}");
}

#[tokio::test]
async fn a_list_does_not_carry_the_prompts() {
    let rig = rig();
    let (id, version) = rig.create_with(None, json!({ "system_prompt": "be brief" })).await;
    let store = rig.store().await;
    let row = cmds::row(&store.get(id).unwrap());
    assert!(row.get("settings").is_none() && row["title"] == "t");
    let c = cmds::get(&rig.app, id).await.unwrap();
    assert_eq!(c["conversation"]["settings"], json!({ "system_prompt": "be brief", "params": {} }));
    assert_eq!(c["conversation"]["version"], version);
}

/// The local request body has the three states the settings describe: an old conversation with no global choice omits
/// enable_thinking, an explicit Off still sends false, and a conversation saved with empty parameters sends nothing.
#[tokio::test]
async fn a_local_turn_omits_thinking_unless_it_is_switched_off() {
    let (mut rig, server) = (rig(), Server::new().await);
    rig.run_local(&server, "llama_cpp");
    let (id, version) = rig.create(Some(Pick::Local {})).await;
    let t = rig.send(id, None, version, "first").await;
    let conn = server.next_local().await;
    assert_eq!(conn.body.get("chat_template_kwargs"), None, "unset everywhere leaves it to the chat template");
    conn.notes("ok").await;
    let done = rig.done(&t["request"]).await;
    rig.app.settings.lock().unwrap().chat = plinth_runtime::settings::ChatSettings { max_tokens: None, thinking: Some(false) };
    let t = rig.send(id, t["reply"].as_i64(), done["version"].as_i64().unwrap(), "second").await;
    let conn = server.next_local().await;
    assert_eq!(conn.body["chat_template_kwargs"], json!({ "enable_thinking": false }), "an explicit Off still reaches the engine");
    conn.notes("ok").await;
    rig.done(&t["request"]).await;
    // once a conversation has its own parameters, even all empty, the global switch is not its own
    let (id, version) = rig.create_with(Some(Pick::Local {}), json!({ "params": {} })).await;
    let t = rig.send(id, None, version, "own").await;
    let conn = server.next_local().await;
    assert_eq!(conn.body.get("chat_template_kwargs"), None);
    conn.notes("ok").await;
    rig.done(&t["request"]).await;
    // a conversation that switched its own thinking off sends false
    let (id, version) = rig.create_with(Some(Pick::Local {}), json!({ "params": { "thinking": false } })).await;
    let t = rig.send(id, None, version, "off").await;
    let conn = server.next_local().await;
    assert_eq!(conn.body["chat_template_kwargs"], json!({ "enable_thinking": false }));
    conn.notes("ok").await;
    rig.done(&t["request"]).await;
}
