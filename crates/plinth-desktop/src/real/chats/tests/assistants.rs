//! The assistants and the phrases of the composer.

use super::{super::assistants, *};
use base64::prelude::{Engine, BASE64_STANDARD};

async fn save(rig: &Rig, v: Value) -> Result<Value, Coded> {
    assistants::save(&rig.app, serde_json::from_value(v).unwrap()).await
}

/// What the page gets the first time after a start.
async fn restart(rig: &Rig) -> Value {
    *rig.app.chats.assistants.lock().await = false;
    let mut v = assistants::read(&rig.app).await.unwrap();
    v.as_object_mut().unwrap().remove("damaged");
    v
}

/// Assistants with one picture each, saved, and the names of the pictures.
async fn with_pictures(rig: &Rig, pictures: &[&[u8]]) -> (Value, Vec<String>) {
    let list: Vec<_> = pictures.iter().enumerate().map(|(i, p)| json!({ "id": format!("a{i}"), "cover": { "mime": "image/png", "data": BASE64_STANDARD.encode(p) } })).collect();
    let v = save(rig, json!({ "assistants": list })).await.unwrap();
    let names = v["assistants"].as_array().unwrap()[1..].iter().map(|a| a["cover"]["image"].as_str().unwrap().to_string()).collect();
    (v, names)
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
async fn what_is_saved_comes_back_as_it_was() {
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

/// The damaged file is the only one that names the pictures, and the user may repair it days later.
#[tokio::test]
async fn pictures_outlast_a_damaged_file() {
    let rig = rig();
    let path = rig.dir.path().join("chat/assistants.json");
    let (saved, names) = with_pictures(&rig, &[b"one", b"two"]).await;
    let good = std::fs::read(&path).unwrap();
    std::fs::write(&path, &good[..good.len() - 5]).unwrap();
    let v = assistants::read(&rig.app).await.unwrap();
    save(&rig, json!({})).await.unwrap();
    restart(&rig).await;
    // repaired and put back
    std::fs::remove_file(v["damaged"].as_str().unwrap()).unwrap();
    std::fs::write(&path, &good).unwrap();
    assert_eq!(restart(&rig).await, saved);
    for (name, bytes) in names.iter().zip([b"one", b"two"]) {
        assert_eq!(assistants::cover(&rig.app, name.clone()).await.unwrap(), bytes);
    }
}

/// Undo is a save of what was there before. Only the next start removes the picture of an assistant that is gone.
#[tokio::test]
async fn an_assistant_comes_back_with_its_picture_until_the_next_start() {
    let rig = rig();
    let (before, names) = with_pictures(&rig, &[b"gone", b"shared", b"shared"]).await;
    assert_eq!(names[1], names[2]);
    let foreign = rig.dir.path().join("chat/covers/holiday.png");
    std::fs::write(&foreign, b"mine").unwrap();
    let mut after = before.clone();
    after["assistants"].as_array_mut().unwrap().drain(1..3); // the first, and one of the two that share
    save(&rig, after.clone()).await.unwrap();
    assistants::read(&rig.app).await.unwrap();
    save(&rig, before.clone()).await.unwrap();
    assert_eq!(restart(&rig).await, before);
    assert_eq!(assistants::cover(&rig.app, names[0].clone()).await.unwrap(), b"gone");

    save(&rig, after).await.unwrap();
    restart(&rig).await;
    assert_eq!(code(assistants::cover(&rig.app, names[0].clone()).await), Code::ChatNotFound);
    assert_eq!(assistants::cover(&rig.app, names[1].clone()).await.unwrap(), b"shared");
    assert!(foreign.exists(), "a file of the user is left alone");
}

/// A newer Plinth may write covers in another way, or the whole file. Its pictures are not ours to judge.
#[tokio::test]
async fn pictures_that_the_file_names_in_another_way_stay() {
    for gone in ["cover", "assistants"] {
        let rig = rig();
        let path = rig.dir.path().join("chat/assistants.json");
        let (_, names) = with_pictures(&rig, &[b"one"]).await;
        let mut file: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        if gone == "cover" {
            file["assistants"][1]["cover"] = json!({ "picture": { "file": names[0], "fit": "whole" } });
        } else {
            file.as_object_mut().unwrap().remove("assistants");
        }
        // JSON may escape any letter
        let escaped = format!("\\u{:04x}{}", names[0].as_bytes()[0], &names[0][1..]);
        std::fs::write(&path, file.to_string().replace(&names[0], &escaped)).unwrap();
        restart(&rig).await;
        assert_eq!(assistants::cover(&rig.app, names[0].clone()).await.unwrap(), b"one", "{gone}");
    }
}
