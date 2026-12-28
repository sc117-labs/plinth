//! The assistants and the phrases of the composer.

use super::{super::assistants, *};
use base64::prelude::{Engine, BASE64_STANDARD};

async fn save(rig: &Rig, v: Value) -> Result<Value, Coded> {
    assistants::save(&rig.app, serde_json::from_value(v).unwrap()).await
}

fn covers(rig: &Rig) -> usize {
    std::fs::read_dir(rig.dir.path().join("chat/covers")).map_or(0, |d| d.count())
}

#[tokio::test]
async fn the_plain_assistant_is_always_there_and_begins_with_what_the_user_had_changed() {
    let rig = rig();
    let v = assistants::read(&rig.app).await.unwrap();
    assert_eq!(v, json!({ "default": "plain", "assistants": [{ "id": "plain", "name": "", "system_prompt": "", "params": {}, "cover": "dawn" }], "snippets": [], "damaged": null }));
    assert!(!rig.dir.path().join("chat/assistants.json").exists(), "nothing is written before the user saves");
    rig.app.settings.lock().unwrap().chat = plinth_runtime::settings::ChatSettings { max_tokens: None, thinking: Some(false) };
    assert_eq!(assistants::read(&rig.app).await.unwrap()["assistants"][0]["params"], json!({ "thinking": false }));
    // deleted with the one that was the default
    let v = save(&rig, json!({ "default": "gone", "assistants": [{ "id": "b" }] })).await.unwrap();
    assert_eq!((&v["default"], &v["assistants"][0]["id"], &v["assistants"][1]["id"]), (&json!("plain"), &json!("plain"), &json!("b")));
}

#[tokio::test]
async fn what_is_saved_comes_back_as_it_was_and_a_picture_goes_with_its_assistant() {
    let rig = rig();
    let picture = b"not really a picture";
    let v = json!({
        "default": "tr",
        "assistants": [
            { "id": "plain", "name": "Just chat", "params": { "temperature": 0.3 }, "cover": "tide" },
            { "id": "tr", "name": "Translator", "system_prompt": "Leave {{this}} and {that} alone.", "params": {},
              "model": { "kind": "service", "host": "api.example.com", "model": "m" }, "cover": { "mime": "image/png", "data": BASE64_STANDARD.encode(picture) } },
            { "id": "lo", "model": { "kind": "local", "model": "a/b.gguf" } },
        ],
        "snippets": [{ "id": "s", "title": "Short", "text": "In one sentence, please.\n" }],
    });
    let saved = save(&rig, v.clone()).await.unwrap();
    let image = saved["assistants"][1]["cover"]["image"].as_str().unwrap().to_string();
    assert_eq!(assistants::cover(&rig.app, image.clone()).await.unwrap(), picture);
    let mut again = assistants::read(&rig.app).await.unwrap();
    again.as_object_mut().unwrap().remove("damaged");
    assert_eq!(again, saved);
    assert_eq!((&again["assistants"][1]["system_prompt"], &again["assistants"][1]["model"], &again["snippets"]), (&v["assistants"][1]["system_prompt"], &v["assistants"][1]["model"], &v["snippets"]));

    // a copy has the same picture, which stays as long as one of them is there
    let mut two = saved.clone();
    let mut copy = two["assistants"][1].clone();
    copy["id"] = json!("tr2");
    two["assistants"].as_array_mut().unwrap().push(copy);
    let mut one = save(&rig, two).await.unwrap();
    one["assistants"].as_array_mut().unwrap().remove(1);
    let one = save(&rig, one).await.unwrap();
    assert_eq!(covers(&rig), 1);
    let mut none = one;
    none["assistants"].as_array_mut().unwrap().pop();
    save(&rig, none).await.unwrap();
    assert_eq!(covers(&rig), 0);
    assert_eq!(code(assistants::cover(&rig.app, image).await), Code::ChatNotFound);
    assert_eq!(code(assistants::cover(&rig.app, "../assistants.json".into()).await), Code::ChatNotFound);
}

#[tokio::test]
async fn a_save_that_fails_says_so_and_a_damaged_file_is_kept() {
    let rig = rig();
    let path = rig.dir.path().join("chat/assistants.json");
    save(&rig, json!({ "assistants": [{ "id": "a", "name": "kept" }] })).await.unwrap();
    // a folder in the place of the temporary file: it cannot be written
    std::fs::create_dir(path.with_extension("tmp")).unwrap();
    assert!(save(&rig, json!({})).await.is_err());
    assert_eq!(assistants::read(&rig.app).await.unwrap()["assistants"][1]["name"], "kept");
    std::fs::remove_dir(path.with_extension("tmp")).unwrap();

    // a newer version knows more: that is no damage
    std::fs::write(&path, r#"{ "new": 1, "assistants": [{ "id": "a", "name": "newer", "params": { "top_p": 0.5, "new": 1 }, "cover": 7, "model": { "kind": "new" } }] }"#).unwrap();
    let v = assistants::read(&rig.app).await.unwrap();
    assert_eq!((&v["damaged"], &v["assistants"][1]["name"], &v["assistants"][1]["params"], &v["assistants"][1]["cover"]), (&Value::Null, &json!("newer"), &json!({ "top_p": 0.5 }), &json!("dawn")));

    std::fs::write(&path, r#"{ "assistants": [ { "name": "by hand" "#).unwrap();
    let v = assistants::read(&rig.app).await.unwrap();
    assert_eq!(v["assistants"].as_array().unwrap().len(), 1);
    save(&rig, json!({})).await.unwrap();
    assert!(std::fs::read_to_string(v["damaged"].as_str().unwrap()).unwrap().contains("by hand"));
}
