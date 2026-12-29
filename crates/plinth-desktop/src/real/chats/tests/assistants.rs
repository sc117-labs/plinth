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
    // the page reads the library once at every start before any save; that first read does the sweep
    restart(&rig).await;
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

/// A new start sweeps on its first successful read of the library, also when the first operation was a save or a picture
/// read, or a read that failed; a picture the library names is never removed.
#[tokio::test]
async fn the_first_read_cleans_orphans_after_a_save_a_cover_or_a_failed_read() {
    let orphan = format!("{}.png", "c".repeat(64));
    // first operation: a save
    let first_rig = rig();
    let (saved, names) = with_pictures(&first_rig, &[b"kept"]).await;
    let covers = first_rig.dir.path().join("chat/covers");
    std::fs::write(covers.join(&orphan), b"old").unwrap();
    *first_rig.app.chats.assistants.lock().await = false;
    let mut next = saved.clone();
    next["assistants"].as_array_mut().unwrap().push(json!({ "id": "b", "name": "B" }));
    save(&first_rig, next).await.unwrap();
    assert!(covers.join(&orphan).exists(), "a save removes no picture");
    let v = assistants::read(&first_rig.app).await.unwrap();
    assert!(!covers.join(&orphan).exists(), "the first read after a save sweeps");
    assert_eq!(assistants::cover(&first_rig.app, names[0].clone()).await.unwrap(), b"kept");
    assert_eq!(v["assistants"][1]["cover"]["image"], names[0]);

    // first operation: reading a picture
    let rig_pic = rig();
    let (_, names) = with_pictures(&rig_pic, &[b"kept"]).await;
    let covers = rig_pic.dir.path().join("chat/covers");
    std::fs::write(covers.join(&orphan), b"old").unwrap();
    *rig_pic.app.chats.assistants.lock().await = false;
    assert_eq!(assistants::cover(&rig_pic.app, names[0].clone()).await.unwrap(), b"kept");
    assert!(covers.join(&orphan).exists(), "reading a picture removes nothing");
    assistants::read(&rig_pic.app).await.unwrap();
    assert!(!covers.join(&orphan).exists(), "the first read after a cover read sweeps");
    assert_eq!(assistants::cover(&rig_pic.app, names[0].clone()).await.unwrap(), b"kept");

    // first operation: reading the index fails, and is tried again
    let rig_fail = rig();
    let (_, names) = with_pictures(&rig_fail, &[b"kept"]).await;
    let chat = rig_fail.dir.path().join("chat");
    let covers = chat.join("covers");
    let path = chat.join("assistants.json");
    let good = std::fs::read(&path).unwrap();
    std::fs::write(covers.join(&orphan), b"old").unwrap();
    std::fs::remove_file(&path).unwrap();
    std::fs::create_dir(&path).unwrap();
    *rig_fail.app.chats.assistants.lock().await = false;
    assert!(assistants::read(&rig_fail.app).await.is_err(), "a directory is not the library");
    assert!(covers.join(&orphan).exists(), "a failed read removes nothing");
    std::fs::remove_dir(&path).unwrap();
    std::fs::write(&path, &good).unwrap();
    assistants::read(&rig_fail.app).await.unwrap();
    assert!(!covers.join(&orphan).exists(), "the retry after a failed read sweeps");
    assert_eq!(assistants::cover(&rig_fail.app, names[0].clone()).await.unwrap(), b"kept");
}

/// A save whose index cannot be replaced leaves no new picture and no temporary file, and removes nothing that was there:
/// a shared picture and an unrelated file in the folder. A folder created only for the save goes away with it.
#[tokio::test]
async fn a_failed_index_replace_leaves_no_new_picture_or_temp_file_and_keeps_shared_ones() {
    let first_rig = rig();
    let (before, names) = with_pictures(&first_rig, &[b"shared"]).await;
    let chat = first_rig.dir.path().join("chat");
    let covers = chat.join("covers");
    let foreign = covers.join("holiday.png");
    std::fs::write(&foreign, b"mine").unwrap();
    let path = chat.join("assistants.json");
    std::fs::remove_file(&path).unwrap();
    std::fs::create_dir(&path).unwrap();
    let mut next = before.clone();
    next["assistants"].as_array_mut().unwrap().push(json!({ "id": "b", "cover": { "mime": "image/png", "data": BASE64_STANDARD.encode(b"new picture") } }));
    // another assistant with the same picture another assistant already uses: that file was there before this save
    next["assistants"].as_array_mut().unwrap().push(json!({ "id": "c", "cover": { "mime": "image/png", "data": BASE64_STANDARD.encode(b"shared") } }));
    assert!(save(&first_rig, next.clone()).await.is_err());
    let expected_new = format!("{}.png", plinth_core::hash::sha256_bytes(b"new picture"));
    let listed = |dir: &std::path::Path| std::fs::read_dir(dir).unwrap().flatten().map(|e| e.file_name().into_string().unwrap()).collect::<Vec<_>>();
    let after = listed(&covers);
    assert!(!after.contains(&expected_new), "the new picture is removed again: {after:?}");
    assert!(after.contains(&names[0]) && after.contains(&"holiday.png".into()), "what was there stays: {after:?}");
    assert!(!after.iter().any(|n| n.ends_with(".tmp")), "no cover temp file stays: {after:?}");
    assert!(!listed(&chat).iter().any(|n| n.ends_with(".tmp")), "no index temp file stays: {:?}", listed(&chat));
    assert_eq!(std::fs::read(covers.join(&names[0])).unwrap(), b"shared");
    assert_eq!(std::fs::read(&foreign).unwrap(), b"mine");
    // once the place of the index is free again, the same save works and the shared picture is still there
    std::fs::remove_dir(&path).unwrap();
    let saved = save(&first_rig, next).await.unwrap();
    assert!(covers.join(&expected_new).exists());
    assert_eq!(saved["assistants"].as_array().unwrap().len(), 4);
    assert_eq!(std::fs::read(covers.join(&names[0])).unwrap(), b"shared");

    // a folder created only for this save goes away with it when the index cannot be written
    let rig_new = rig();
    let chat = rig_new.dir.path().join("chat");
    std::fs::create_dir_all(&chat).unwrap();
    std::fs::create_dir(chat.join("assistants.json")).unwrap();
    assert!(save(&rig_new, json!({ "assistants": [{ "id": "b", "cover": { "mime": "image/png", "data": BASE64_STANDARD.encode(b"only") } }] })).await.is_err());
    assert!(!chat.join("covers").exists(), "the new cover folder is removed with the failed save");
    assert!(!listed(&chat).iter().any(|n| n.ends_with(".tmp")), "no temp file stays: {:?}", listed(&chat));
}

#[test]
fn a_damaged_file_for_a_new_backup_does_not_overwrite_an_earlier_one() {
    let dir = tempfile::tempdir().unwrap();
    let chat = dir.path();
    let base = assistants::damaged(chat, 1234);
    assert_eq!(base.file_name().unwrap().to_str().unwrap(), "assistants.damaged-1234.json");
    std::fs::write(&base, b"first").unwrap();
    let second = assistants::damaged(chat, 1234);
    assert_ne!(second, base);
    assert_eq!(second.file_name().unwrap().to_str().unwrap(), "assistants.damaged-1234-1.json");
    std::fs::write(&second, b"second").unwrap();
    assert_eq!(assistants::damaged(chat, 1234).file_name().unwrap().to_str().unwrap(), "assistants.damaged-1234-2.json");
}

/// Two damaged files in a row keep both copies, and a damaged copy beside the library still stops the sweep.
#[tokio::test]
async fn a_second_damaged_file_keeps_the_first_backup_and_holds_the_sweep() {
    let rig_new = rig();
    let chat = rig_new.dir.path().join("chat");
    std::fs::create_dir_all(&chat).unwrap();
    let path = chat.join("assistants.json");
    std::fs::write(&path, "bad one").unwrap();
    let first = assistants::read(&rig_new.app).await.unwrap()["damaged"].as_str().unwrap().to_string();
    std::fs::write(&path, "bad two").unwrap();
    let second = assistants::read(&rig_new.app).await.unwrap()["damaged"].as_str().unwrap().to_string();
    assert_ne!(first, second);
    assert_eq!(std::fs::read_to_string(&first).unwrap(), "bad one");
    assert_eq!(std::fs::read_to_string(&second).unwrap(), "bad two");
    // a valid library and an orphan picture: with a damaged copy beside it, nothing is swept
    std::fs::write(&path, json!({ "assistants": [] }).to_string()).unwrap();
    let covers = chat.join("covers");
    std::fs::create_dir_all(&covers).unwrap();
    let orphan = format!("{}.png", "d".repeat(64));
    std::fs::write(covers.join(&orphan), b"old").unwrap();
    *rig_new.app.chats.assistants.lock().await = false;
    assistants::read(&rig_new.app).await.unwrap();
    assert!(covers.join(&orphan).exists(), "a damaged copy keeps the pictures until it is gone");
}
