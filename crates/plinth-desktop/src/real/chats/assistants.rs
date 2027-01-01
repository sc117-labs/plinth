//! The assistants a new conversation can begin with, and the phrases the composer can insert: `chat/assistants.json`, with the pictures
//! beside it in `chat/covers`. An assistant is a template. What it has is copied into a conversation, so nothing here changes one that
//! exists. It is a file of its own because the settings go into the diagnostics package, and an old Plinth can open the database as before.

use super::{own::Params, *};
use base64::prelude::{Engine, BASE64_STANDARD};
use plinth_core::{hash::sha256_bytes, msg::io_coded};
use plinth_runtime::settings::ChatSettings;
use serde::{de::DeserializeOwned, Deserialize, Deserializer, Serialize};
use std::{
    fs, io::Write,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

/// The assistant that is always there. It has no name of its own unless the user gives it one: the page has the word.
const PLAIN: &str = "plain";
/// How the name of a file that could not be read begins.
const DAMAGED: &str = "assistants.damaged-";

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Library {
    /// The assistant a new conversation begins with.
    default: String,
    assistants: Vec<Assistant>,
    snippets: Vec<Snippet>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Assistant {
    id: String,
    name: String,
    system_prompt: String,
    #[serde(deserialize_with = "params")]
    params: Params,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "readable")]
    model: Option<Model>,
    #[serde(deserialize_with = "readable")]
    cover: Cover,
}

/// A newer Plinth may write more parameters or another kind of cover. That is left out here; the file as a whole is not damaged by it.
fn params<'de, D: Deserializer<'de>>(d: D) -> Result<Params, D::Error> {
    Value::deserialize(d).map(|v| Params::read(&v))
}

fn readable<'de, D: Deserializer<'de>, T: DeserializeOwned + Default>(d: D) -> Result<T, D::Error> {
    Value::deserialize(d).map(|v| serde_json::from_value(v).unwrap_or_default())
}

/// Which model it is meant for. For a service the host is there as well, so the page notices when another service was saved since.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum Model {
    Local { model: String },
    Service { host: String, model: String },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
enum Cover {
    /// One that the page can draw, by its name.
    Drawn(String),
    /// A picture in `covers`.
    Image { image: String },
    /// Only from the page: a picture that is not a file yet, in base64.
    New { mime: String, data: String },
}

impl Default for Cover {
    fn default() -> Cover {
        Cover::Drawn("dawn".into())
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Snippet {
    id: String,
    title: String,
    text: String,
}

impl Library {
    /// The plain assistant is there and first, and the default is one that is there. Both can be missing in a file that was edited by hand,
    /// and the default is after its assistant was deleted.
    fn whole(mut self, chat: &ChatSettings) -> Library {
        match self.assistants.iter().position(|a| a.id == PLAIN) {
            Some(at) => self.assistants[..=at].rotate_right(1),
            None => {
                // what held for every conversation before there were assistants; what the user never changed stays empty
                let params = Params { max_tokens: chat.max_tokens.and_then(std::num::NonZeroU32::new), thinking: chat.thinking, ..Params::default() };
                self.assistants.insert(0, Assistant { id: PLAIN.into(), params, ..Assistant::default() });
            }
        }
        if !self.assistants.iter().any(|a| a.id == self.default) {
            self.default = PLAIN.into();
        }
        self
    }

    /// The custom prompts of Live and Pi are the saved assistants, except `plain` and the ones without a prompt.
    fn prompt_entries(&self) -> Vec<PromptEntry> {
        self.assistants
            .iter()
            .filter(|a| a.id != PLAIN && !a.system_prompt.trim().is_empty())
            .map(|a| PromptEntry { id: a.id.clone(), name: a.name.clone(), system_prompt: a.system_prompt.clone() })
            .collect()
    }

    fn find_prompt(&self, id: &str) -> Option<&Assistant> {
        self.assistants.iter().find(|a| a.id == id && a.id != PLAIN)
    }
}

/// One prompt that Live or Pi can select: a saved assistant with a non-empty system prompt.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct PromptEntry {
    pub id: String,
    pub name: String,
    pub system_prompt: String,
}

static NEXT_PROMPT: AtomicU64 = AtomicU64::new(1);

/// What the file says. One that is no JSON of ours (edited by hand, with a comma missing) is kept under another name, which is the second
/// answer: the next save would write over it. The `first` time after a start it also removes the pictures that are not used any more. Not
/// sooner, so an assistant that was deleted can be brought back with its picture.
fn load(chat: &Path, settings: &ChatSettings, first: bool) -> Result<(Library, Option<PathBuf>), Coded> {
    let path = chat.join("assistants.json");
    let bytes = match fs::read(&path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok((Library::default().whole(settings), None)),
        Err(e) => return Err(io_coded(&path, &e)),
    };
    if let Ok(library) = serde_json::from_slice::<Library>(&bytes) {
        if first {
            sweep(chat, &bytes);
        }
        return Ok((library.whole(settings), None));
    }
    let kept = damaged(chat, plinth_chatstore::now_ms());
    fs::rename(&path, &kept).map_err(|e| io_coded(&path, &e))?;
    Ok((Library::default().whole(settings), Some(kept)))
}

/// Removes our pictures that the file does not name anywhere. Its JSON is asked as it is and not what was read from it, for a newer Plinth
/// may name them in a way that is not known here. While a damaged file is there, it may be the one that names them.
fn sweep(chat: &Path, file: &[u8]) {
    let Some(file) = serde_json::from_slice::<Value>(file).ok().filter(|v| v["assistants"].is_array()) else { return };
    // written again, so a name with escapes in it looks like any other
    let file = file.to_string();
    let files = |dir: &Path| fs::read_dir(dir).into_iter().flatten().flatten().filter_map(|f| f.file_name().into_string().ok()).collect::<Vec<_>>();
    if files(chat).iter().any(|name| name.starts_with(DAMAGED)) {
        return;
    }
    let covers = chat.join("covers");
    for name in files(&covers) {
        let ours = name.split_once('.').is_some_and(|(hash, kind)| hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()) && ["png", "jpg", "webp"].contains(&kind));
        if ours && !file.contains(&name) {
            // the next start tries again
            let _ = fs::remove_file(covers.join(name));
        }
    }
}

/// A free name for a file of ours that could not be read, so two damaged files in the same millisecond do not overwrite
/// each other (and on Windows the rename still succeeds).
pub(super) fn damaged(chat: &Path, ms: i64) -> PathBuf {
    let mut n = 0u32;
    loop {
        let name = if n == 0 { format!("{DAMAGED}{ms}.json") } else { format!("{DAMAGED}{ms}-{n}.json") };
        let path = chat.join(name);
        if !path.exists() {
            return path;
        }
        n += 1;
    }
}

/// Saves everything, new pictures first. Whatever fails before the rename leaves what was there: pictures created by this
/// save are removed again, while a picture that was there already (a shared one, or another file) stays.
fn store(chat: &Path, library: Library, settings: &ChatSettings) -> Result<Library, Coded> {
    let (mut library, covers) = (library.whole(settings), chat.join("covers"));
    // Check and decode every new picture first, so a bad one leaves nothing behind either.
    let mut fresh = Vec::new();
    for a in &library.assistants {
        if let Cover::New { mime, data } = &a.cover {
            let kind = match mime.as_str() {
                "image/png" => "png",
                "image/jpeg" => "jpg",
                "image/webp" => "webp",
                _ => return Err(not_accepted("the kind of the picture")),
            };
            let bytes = BASE64_STANDARD.decode(data).map_err(|_| not_accepted("the picture is no base64"))?;
            fresh.push((format!("{}.{kind}", sha256_bytes(&bytes)), bytes));
        }
    }
    let covers_existed = covers.exists();
    let mut created: Vec<PathBuf> = Vec::new();
    let mut next = 0;
    let written = (|| {
        for a in &mut library.assistants {
            if let Cover::New { .. } = &a.cover {
                let (image, bytes) = &fresh[next];
                next += 1;
                fs::create_dir_all(&covers).map_err(|e| io_coded(&covers, &e))?;
                let dest = covers.join(image);
                let existed = dest.exists();
                replace(&dest, bytes)?;
                if !existed {
                    created.push(dest);
                }
                a.cover = Cover::Image { image: image.clone() };
            }
        }
        replace(&chat.join("assistants.json"), &serde_json::to_vec_pretty(&library).expect("plain JSON"))?;
        Ok::<(), Coded>(())
    })();
    if let Err(e) = written {
        for path in created {
            let _ = fs::remove_file(path);
        }
        if !covers_existed {
            let _ = fs::remove_dir(&covers);
        }
        return Err(e);
    }
    Ok(library)
}

/// All of the new bytes or all of the old ones, also when the power goes.
fn replace(path: &Path, bytes: &[u8]) -> Result<(), Coded> {
    let tmp = path.with_extension("tmp");
    let written = (|| {
        let mut f = fs::File::create(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        drop(f);
        fs::rename(&tmp, path)?;
        // on Linux the new name is on the disk only after this; the file is replaced already, so a failure changes nothing
        #[cfg(unix)]
        let _ = path.parent().map(|dir| fs::File::open(dir)?.sync_all());
        Ok(())
    })();
    if written.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    written.map_err(|e| io_coded(path, &e))
}

/// The bytes of a picture. The name comes from the page, so it must be a name and not a way to another folder.
fn picture(chat: &Path, name: &str) -> Result<Vec<u8>, Coded> {
    if !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '.') {
        return Err(Coded::new(Code::ChatNotFound));
    }
    let path = chat.join("covers").join(name);
    fs::read(&path).map_err(|e| if e.kind() == std::io::ErrorKind::NotFound { Coded::new(Code::ChatNotFound) } else { io_coded(&path, &e) })
}

fn not_accepted(what: &str) -> Coded {
    coded(Code::ChatNotAccepted, &[("detail", json!(what))])
}

/// Runs one of the above in the folder of the conversations. Opening the store makes that folder, readable for its owner only. One at a
/// time, so two saves cannot write the same temporary file.
async fn in_folder<T: Send + 'static>(app: &App, sweep: bool, f: impl FnOnce(&Path, &ChatSettings, bool) -> Result<T, Coded> + Send + 'static) -> Result<T, Coded> {
    app.chats.saved().await?;
    let mut used = app.chats.assistants.lock().await;
    // Only a successful read of the library sweeps, not a save or a cover read before it, and a failed read is tried again.
    let first = sweep && !*used;
    let (chat, settings) = (app.chats.dir.join("chat"), app.settings().chat);
    let result = tokio::task::spawn_blocking(move || f(&chat, &settings, first)).await.unwrap_or_else(|_| Err(store_error(Error::Database(0))));
    if first && result.is_ok() {
        *used = true;
    }
    result
}

pub(super) async fn read(app: &App) -> Result<Value, Coded> {
    let (library, damaged) = in_folder(app, true, load).await?;
    let mut v = json!(library);
    v["damaged"] = json!(damaged);
    Ok(v)
}

pub(super) async fn save(app: &App, library: Library) -> Result<Value, Coded> {
    in_folder(app, false, move |chat, settings, _| store(chat, library, settings)).await.map(|library| json!(library))
}

pub(super) async fn cover(app: &App, name: String) -> Result<Vec<u8>, Coded> {
    in_folder(app, false, move |chat, _, _| picture(chat, &name)).await
}

/// The saved custom prompts. Reusing the assistants file keeps one prompt library for Chat, Live and Pi.
pub(super) async fn prompt_list(app: &App) -> Result<Vec<PromptEntry>, Coded> {
    let (library, _) = in_folder(app, true, load).await?;
    Ok(library.prompt_entries())
}

/// Creates a saved prompt (no id) or changes only the name and prompt of an existing assistant, keeping its pictures,
/// parameters and model. Returns the saved entry.
pub(super) async fn prompt_save(app: &App, id: Option<&str>, name: String, system_prompt: String) -> Result<PromptEntry, Coded> {
    let id = id.map(str::to_string);
    in_folder(app, false, move |chat, settings, _| {
        let (mut library, _) = load(chat, settings, false)?;
        let id = match id {
            Some(id) => {
                let Some(a) = library.assistants.iter_mut().find(|a| a.id == id && a.id != PLAIN) else {
                    return Err(Coded::new(Code::ChatNotFound));
                };
                a.name = name;
                a.system_prompt = system_prompt;
                a.id.clone()
            }
            None => {
                let now = plinth_chatstore::now_ms();
                let mut candidate = format!("prompt-{now}-{}", NEXT_PROMPT.fetch_add(1, Ordering::Relaxed));
                let mut n = 1u32;
                while library.assistants.iter().any(|a| a.id == candidate) {
                    candidate = format!("prompt-{now}-{n}");
                    n += 1;
                }
                library.assistants.push(Assistant {
                    id: candidate.clone(),
                    name,
                    system_prompt,
                    ..Assistant::default()
                });
                candidate
            }
        };
        let saved = store(chat, library, settings)?;
        let entry = saved.find_prompt(&id).cloned().ok_or_else(|| Coded::new(Code::ChatNotFound))?;
        Ok(PromptEntry { id: entry.id, name: entry.name, system_prompt: entry.system_prompt })
    })
    .await
}

/// Deletes a saved prompt. `plain` and an unknown id are refused; the caller falls back to the default when it was selected.
pub(super) async fn prompt_delete(app: &App, id: &str) -> Result<(), Coded> {
    let id = id.to_string();
    in_folder(app, false, move |chat, settings, _| {
        let (mut library, _) = load(chat, settings, false)?;
        let Some(at) = library.assistants.iter().position(|a| a.id == id && a.id != PLAIN) else {
            return Err(Coded::new(Code::ChatNotFound));
        };
        library.assistants.remove(at);
        store(chat, library, settings)?;
        Ok(())
    })
    .await
}
