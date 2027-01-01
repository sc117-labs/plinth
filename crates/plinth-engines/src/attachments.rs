//! Attachments in a chat message: pictures for a model that can see, and text files as context (issue #239).
//!
//! The page reads the file itself (a file picker, a drop or a paste gives it the bytes, and nothing is uploaded
//! anywhere), then sends the message with an `attachments` list next to its text. This module is what turns that
//! list into the request an engine already understands, and the one place that decides what is refused:
//!
//! * **Pictures** need a model that can see: the same facts the library card and the prepare plan use
//!   ([`crate::vision::MultimodalState`]) — a vision architecture with a projector beside its weights, or a
//!   native pack whose engine reads pictures itself. On a text-only model the message is refused before it is
//!   sent ([`Refusal::ImagesRefused`]), never silently dropped.
//! * **Text files** (text, code, Markdown, and the web's own text formats) are sent whole, as text with their name and
//!   size. Whether that fits is a question of the context, which the page answers before anything is sent. A file that is
//!   only kept with the message ([`is_kept`]) is not sent.
//! * The request shapes are the ones the gateway already carries: OpenAI `content` parts (`text` and
//!   `image_url`, a `data:` URL) for `/v1/chat/completions`, and Anthropic blocks (`text` and `image` with a
//!   base64 `source`) for `/v1/messages`. The gateway's Anthropic translation turns the second into the first,
//!   so both end up in front of the engine in the shape llama.cpp reads.
//!
//! PDF and Office files come here as the text that was taken out of them, under a name that says so (`report.pdf.txt`).

use std::path::Path;

use plinth_core::msg::{Code, Coded, HasCode};
use serde_json::{json, Value};

use crate::vision::{MultimodalState, VisionKind};

/// The largest picture accepted: the bytes on disk, which is also what the base64 payload is measured against.
pub const MAX_IMAGE_BYTES: u64 = 10_000_000;
/// The largest text file accepted: what the store keeps of one file. The page lets the user choose from one that does not fit.
pub const MAX_TEXT_FILE_BYTES: u64 = 32_000_000;
/// The parameter of a MIME type that says that a text is kept with its message and not sent: all of a document, of which another
/// file of the message has the pages or passages that were. An older Plinth does not know it and sends the text.
const KEPT: &str = "plinth=kept";

/// Beside [`KEPT`]: the question is about all of it, so it is read in parts for the answer.
const READ: &str = "read=all";

fn has(mime: &str, parameter: &str) -> bool {
    mime.split(';').skip(1).any(|p| p.trim().eq_ignore_ascii_case(parameter))
}

/// Whether a file is only kept with its message ([`KEPT`]).
pub fn is_kept(mime: &str) -> bool {
    has(mime, KEPT)
}

/// Whether a file that is kept is read in parts for the answer to its message.
pub fn is_read_in_parts(mime: &str) -> bool {
    has(mime, KEPT) && has(mime, READ)
}

/// A MIME type without its parameters, in lower case: `text/plain` of `text/plain; charset=utf-8`.
pub fn media_type(mime: &str) -> String {
    mime.split(';').next().unwrap_or_default().trim().to_ascii_lowercase()
}

/// The picture formats a local engine reads from a `data:` URL.
pub const IMAGE_MEDIA_TYPES: &[&str] = &["image/png", "image/jpeg", "image/webp", "image/gif", "image/bmp"];

/// The extensions that are read as pictures. SVG is not one: it is markup, and the engines take bitmaps only.
pub const IMAGE_EXTENSIONS: &[&str] = &["png", "jpg", "jpeg", "webp", "gif", "bmp"];

/// MIME types that are read as text even when the extension is unknown.
pub const TEXT_MEDIA_TYPES: &[&str] = &[
    "text/plain",
    "text/markdown",
    "text/csv",
    "text/tab-separated-values",
    "text/html",
    "text/css",
    "text/xml",
    "text/javascript",
    "application/json",
    "application/xml",
    "application/javascript",
    "application/x-yaml",
    "application/yaml",
    "application/toml",
];

/// Extensions read as text: prose, markup, config and the source code a person keeps next to a model.
pub const TEXT_EXTENSIONS: &[&str] = &[
    // prose and data
    "txt", "text", "md", "markdown", "mdx", "rst", "adoc", "csv", "tsv", "log", "json", "jsonl", "ndjson",
    "yaml", "yml", "toml", "ini", "cfg", "conf", "env", "properties", "xml", "html", "htm", "css", "scss",
    "sass", "less", "svg", "sql", "graphql", "gql", "proto", "diff", "patch",
    // code
    "js", "mjs", "cjs", "ts", "tsx", "jsx", "vue", "svelte", "py", "pyi", "rs", "go", "java", "kt", "kts",
    "c", "h", "cc", "cpp", "cxx", "hpp", "hh", "cs", "rb", "php", "swift", "m", "mm", "dart", "lua", "pl",
    "r", "jl", "scala", "clj", "ex", "exs", "erl", "hs", "ml", "nim", "zig", "sh", "bash", "zsh", "fish",
    "ps1", "psm1", "bat", "cmd", "cmake", "gradle", "make", "mk", "dockerfile", "tf", "hcl", "tex", "bib",
];

/// Extensions that are never read as text, whatever MIME type the page puts next to them: a scan or an Office
/// document claims `text/plain` in some pickers, and its bytes are not something a model can read.
pub const BINARY_EXTENSIONS: &[&str] = &[
    "pdf", "doc", "docx", "xls", "xlsx", "ppt", "pptx", "odt", "ods", "odp", "rtf", "epub", "pages", "numbers", "key",
    "mp3", "wav", "flac", "ogg", "m4a", "aac", "mp4", "m4v", "mov", "mkv", "avi", "webm", "wmv", "zip", "rar", "7z",
    "gz", "tgz", "bz2", "xz", "tar", "exe", "msi", "dll", "so", "dylib", "iso", "img", "bin", "db", "sqlite",
    "parquet", "arrow", "safetensors", "gguf", "onnx", "pt", "pth", "ckpt", "pkl", "npy", "npz", "woff", "woff2",
    "ttf", "otf", "ico", "icns", "psd", "ai", "sketch", "fig", "blend", "stl", "obj", "fbx", "glb", "gltf",
];

/// File names without a dot that are text: `Path::extension` is empty for them, and a person attaches them.
pub const TEXT_NAMES: &[&str] = &["makefile", "dockerfile", "cmakelists.txt", "license", "notice", "readme", "changelog", "authors", "contributing", "gitignore", "gitattributes", "editorconfig", "procfile"];

/// What an attachment is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Image,
    Text,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Image => "image",
            Kind::Text => "text",
        }
    }
}

/// One attachment as the page sent it, checked against the limits above.
#[derive(Clone, Debug, PartialEq)]
pub struct Attachment {
    pub kind: Kind,
    /// The file's name, for the header the model reads and the chip the page shows.
    pub name: String,
    /// The size of the file on disk (the page reports it; a picture's payload is measured as well).
    pub size: u64,
    /// `image/png` for a picture, empty for a text file.
    pub mime: String,
    /// The picture's `data:` URL, or the text of a text file.
    pub body: String,
}

/// Why a message with attachments is refused. The composer refuses the same cases with its own words before
/// anything is sent; this is the backend's own answer when one gets through anyway.
#[derive(Clone, Debug, PartialEq)]
pub enum Refusal {
    Unsupported { name: String },
    TooLarge { name: String, size: u64, limit: u64 },
    /// One picture over [`MAX_IMAGE_BYTES`] (issue #781). Its own case, not [`Refusal::TooLarge`]: the composer makes a
    /// smaller copy of such a picture before it sends, so the sentence has to say that and this one has to stay distinct
    /// from [`Refusal::PicturesOverBudget`], which is about the whole request and not about one file.
    ImageTooLarge { name: String, size: u64, limit: u64 },
    /// The whole request over the gateway's body limit, because of the pictures the conversation keeps (issue #781).
    /// Every picture in it is within its own limit; it is their number, and the history that carries them into every
    /// turn, that makes the request too large. `size` and `limit` are the request's bytes and the gateway's limit, and
    /// `pictures` and `bytes` are how much of it the pictures are.
    PicturesOverBudget { size: u64, limit: u64, pictures: u64, bytes: u64 },
    ImagesRefused { model: String },
    Malformed { name: String },
}

impl HasCode for Refusal {
    fn coded(&self) -> Coded {
        match self {
            Refusal::Unsupported { name } => Coded::new(Code::ChatAttachmentType).with("name", json!(name)),
            Refusal::TooLarge { name, size, limit } => {
                Coded::new(Code::ChatAttachmentSize).with("name", json!(name)).with("size", json!(size)).with("limit", json!(limit))
            }
            Refusal::ImageTooLarge { name, size, limit } => {
                Coded::new(Code::ChatImageTooLarge).with("name", json!(name)).with("size", json!(size)).with("limit", json!(limit))
            }
            Refusal::PicturesOverBudget { size, limit, pictures, bytes } => {
                Coded::new(Code::ChatImageHistory)
                    .with("size", json!(size))
                    .with("limit", json!(limit))
                    .with("pictures", json!(pictures))
                    .with("bytes", json!(bytes))
            }
            Refusal::ImagesRefused { model } => Coded::new(Code::ChatVisionRequired).with("model", json!(model)),
            Refusal::Malformed { name } => Coded::new(Code::ChatAttachmentType).with("name", json!(name)),
        }
    }
}

/// The kind of a file from its name and MIME type, or `None` when this stage does not send it (PDF, Office,
/// audio, video, archives and SVG).
pub fn kind_of(name: &str, mime: &str) -> Option<Kind> {
    let m = media_type(mime);
    let lower = name.to_ascii_lowercase();
    let ext = Path::new(&lower).extension().and_then(|e| e.to_str()).unwrap_or("").to_string();
    if !ext.is_empty() && BINARY_EXTENSIONS.contains(&ext.as_str()) {
        return None;
    }
    if !ext.is_empty() && IMAGE_EXTENSIONS.contains(&ext.as_str()) {
        return Some(Kind::Image);
    }
    if IMAGE_MEDIA_TYPES.contains(&m.as_str()) {
        return Some(Kind::Image);
    }
    if !ext.is_empty() && TEXT_EXTENSIONS.contains(&ext.as_str()) {
        return Some(Kind::Text);
    }
    if TEXT_MEDIA_TYPES.contains(&m.as_str()) || TEXT_NAMES.contains(&lower.as_str()) {
        return Some(Kind::Text);
    }
    None
}

/// Whether a chat message on this model may carry pictures: it understands images and the launch really gives the
/// engine something to see them with. The same rule the library card's "text + images" label reads — a text-only
/// model, a model whose projector is missing and a model the user turned vision off for all refuse, and a native
/// pack whose own files hold the tower accepts.
///
/// This is the *request* only. What the engine that is running right now says it can read is a second fact
/// ([`crate::modality::RunVision`]); [`accepts_images_for_run`] puts the two together.
pub fn accepts_images(state: &MultimodalState) -> bool {
    state.understands_images && !state.turned_off && !state.projector_missing()
}

/// Whether a message on **this run** may carry pictures: what the launch asked for ([`accepts_images`]) and what the
/// running engine itself says it can read. An engine that answers `text` only refuses pictures even when Plinth asked
/// for them (issue #282); an engine that says nothing is not a refusal, and is never a proof either.
pub fn accepts_images_for_run(state: &MultimodalState, run: &crate::modality::RunVision) -> bool {
    accepts_images(state) && run.accepts_images()
}

/// The line that names a text file and its size, before its text.
pub fn text_label(name: &str, bytes: usize) -> String {
    format!("[File: {name} ({bytes} bytes)]\n")
}

/// A text file as the model sees it: its name and its size, then all of it. Plain ASCII around it, so no chat template can mistake it
/// for markup.
pub fn text_context(name: &str, body: &str) -> String {
    format!("{}{body}{}", text_label(name, body.len()), if body.ends_with('\n') { "" } else { "\n" })
}

/// Split a `data:` URL into its media type and its base64 payload, or `None` when it is not one.
pub fn split_data_url(url: &str) -> Option<(&str, &str)> {
    let (media, payload) = url.strip_prefix("data:")?.split_once(',')?;
    let media = media.strip_suffix(";base64")?;
    if media.is_empty() || payload.is_empty() {
        return None;
    }
    Some((media, payload))
}

/// The bytes a base64 payload stands for. The padding is not a byte: 70 bytes are 96 characters with `==`, not 72.
pub fn base64_bytes(payload: &str) -> u64 {
    let pad = payload.bytes().rev().take_while(|b| *b == b'=').count().min(2) as u64;
    (payload.len() as u64 / 4 * 3).saturating_sub(pad)
}

/// The bytes a picture's `data:` URL stands for, or `None` when it is not one.
pub fn payload_bytes(url: &str) -> Option<u64> {
    Some(base64_bytes(split_data_url(url)?.1))
}

/// What the pictures of an outgoing request are (issue #781): how many pictures it carries and the bytes their payloads
/// stand for. Every turn of a conversation is sent again with the next one, so the pictures saved with earlier turns are
/// in every later request; this counts all of them, in the OpenAI `image_url` parts and the Anthropic `image` blocks.
pub fn picture_weight(body: &Value) -> (u64, u64) {
    /// One content part: an OpenAI `image_url` part or an Anthropic `image` block, and the bytes it stands for.
    fn one(part: &Value) -> Option<u64> {
        if let Some(url) = part.get("image_url").and_then(|u| u.get("url")).and_then(Value::as_str) {
            return payload_bytes(url);
        }
        part.get("source").and_then(|s| s.get("data")).and_then(Value::as_str).map(base64_bytes)
    }
    let mut pictures = 0u64;
    let mut bytes = 0u64;
    for m in body.get("messages").and_then(Value::as_array).into_iter().flatten() {
        // A message whose content is a plain string carries no picture; only the parts shape does.
        if let Some(parts) = m.get("content").and_then(Value::as_array) {
            for p in parts.iter().filter_map(one) {
                pictures += 1;
                bytes += p;
            }
        }
    }
    (pictures, bytes)
}

/// A whole request that is larger than `limit` bytes and how much of it is pictures (issue #781).
#[derive(Clone, Debug, PartialEq)]
pub struct OverBudget {
    /// The bytes the request itself takes, as JSON.
    pub size: u64,
    /// The limit it is measured against: the gateway's own body limit.
    pub limit: u64,
    /// How many pictures it carries.
    pub pictures: u64,
    /// The bytes those pictures stand for.
    pub bytes: u64,
}

/// Whether an outgoing request is over the gateway's body limit because of the pictures it carries, and if so what
/// those pictures are. `None` when it fits, and `None` when it is over the limit with no pictures in it: a request
/// that is too large without pictures keeps the gateway's own bare `request_too_large`, which does not blame images.
///
/// This is the check the chat makes *before* it sends, so a request that would meet the gateway's bare
/// `request_too_large` is refused first with a sentence that names the pictures (issue #781). It does not replace the
/// gateway's own check, which stays and is the last word: a request that gets here by a road nobody measured is still
/// refused there. `limit` is a parameter so a test can ask with a small one; the caller passes the gateway's number.
///
/// The size is the exact JSON the request would send, which means a copy of it: a request is measured once, before it
/// is sent, and only on the road to this PC's own gateway.
pub fn over_budget(body: &Value, limit: u64) -> Option<OverBudget> {
    let size = serde_json::to_vec(body).ok()?.len() as u64;
    if size <= limit {
        return None;
    }
    let (pictures, bytes) = picture_weight(body);
    if pictures == 0 {
        return None;
    }
    Some(OverBudget { size, limit, pictures, bytes })
}

/// [`Refusal::PicturesOverBudget`] for a request [`over_budget`] found too large.
impl OverBudget {
    pub fn refusal(&self) -> Refusal {
        Refusal::PicturesOverBudget { size: self.size, limit: self.limit, pictures: self.pictures, bytes: self.bytes }
    }
}

/// The attachments of one message as the page sent them (`{ kind, name, size, mime, url | text }`), checked.
///
/// The kind is worked out here from the name and MIME type, never taken from the page: a page that labels a PDF
/// `text` cannot get its bytes into the prompt. `images` is [`accepts_images`] for the running model, `model` its
/// name for the refusal sentence.
pub fn parse_attachments(message: &Value, images: bool, model: &str) -> Result<Vec<Attachment>, Refusal> {
    let Some(list) = message.get("attachments").and_then(Value::as_array) else { return Ok(Vec::new()) };
    let mut out = Vec::with_capacity(list.len());
    for a in list {
        let name = a.get("name").and_then(Value::as_str).unwrap_or("").to_string();
        let name = if name.trim().is_empty() { String::from("attachment") } else { name };
        let mime = a.get("mime").and_then(Value::as_str).unwrap_or("").to_ascii_lowercase();
        let declared = a.get("size").and_then(Value::as_u64).unwrap_or(0);
        let Some(kind) = kind_of(&name, &mime) else { return Err(Refusal::Unsupported { name }) };
        match kind {
            Kind::Image => {
                if !images {
                    return Err(Refusal::ImagesRefused { model: model.to_string() });
                }
                if declared > MAX_IMAGE_BYTES {
                    return Err(Refusal::ImageTooLarge { name, size: declared, limit: MAX_IMAGE_BYTES });
                }
                let url = a.get("url").and_then(Value::as_str).unwrap_or("");
                let Some((media, payload)) = split_data_url(url) else { return Err(Refusal::Malformed { name }) };
                if !IMAGE_MEDIA_TYPES.contains(&media) {
                    return Err(Refusal::Unsupported { name });
                }
                // The page reports the size; the payload is measured too, so a page that lies cannot send more.
                let bytes = base64_bytes(payload);
                if bytes > MAX_IMAGE_BYTES {
                    return Err(Refusal::ImageTooLarge { name, size: bytes, limit: MAX_IMAGE_BYTES });
                }
                out.push(Attachment { kind, name, size: declared.max(bytes), mime: media.to_string(), body: url.to_string() });
            }
            Kind::Text => {
                if declared > MAX_TEXT_FILE_BYTES {
                    return Err(Refusal::TooLarge { name, size: declared, limit: MAX_TEXT_FILE_BYTES });
                }
                let body = a.get("text").and_then(Value::as_str).unwrap_or("").to_string();
                if body.len() as u64 > MAX_TEXT_FILE_BYTES {
                    return Err(Refusal::TooLarge { name, size: body.len() as u64, limit: MAX_TEXT_FILE_BYTES });
                }
                out.push(Attachment { kind, name, size: declared.max(body.len() as u64), mime: String::new(), body });
            }
        }
    }
    Ok(out)
}

/// The `content` of one message for `/v1/chat/completions`: the plain string the chat has always sent when there is
/// nothing attached, and the `text` / `image_url` parts the gateway passes through to the engine otherwise.
pub fn openai_content(text: &str, atts: &[Attachment]) -> Value {
    if atts.is_empty() {
        return json!(text);
    }
    let mut parts: Vec<Value> = Vec::new();
    if !text.is_empty() {
        parts.push(json!({ "type": "text", "text": text }));
    }
    for a in atts {
        match a.kind {
            Kind::Image => parts.push(json!({ "type": "image_url", "image_url": { "url": a.body } })),
            Kind::Text => parts.push(json!({ "type": "text", "text": text_context(&a.name, &a.body) })),
        }
    }
    json!(parts)
}

/// The `content` of one message for `/v1/messages`: Anthropic blocks, the shape the gateway translates and an
/// engine with its own Messages endpoint reads directly.
pub fn anthropic_content(text: &str, atts: &[Attachment]) -> Value {
    if atts.is_empty() {
        return json!(text);
    }
    let mut blocks: Vec<Value> = Vec::new();
    if !text.is_empty() {
        blocks.push(json!({ "type": "text", "text": text }));
    }
    for a in atts {
        match a.kind {
            Kind::Image => match split_data_url(&a.body) {
                Some((media, data)) => blocks.push(json!({ "type": "image", "source": { "type": "base64", "media_type": media, "data": data } })),
                // A malformed URL never reaches here through `parse_attachments`; keeping it out of the request is
                // still the safe answer for a caller that built an Attachment by hand.
                None => {}
            },
            Kind::Text => blocks.push(json!({ "type": "text", "text": text_context(&a.name, &a.body) })),
        }
    }
    json!(blocks)
}

/// The conversation the page sent, rewritten into the messages the engine receives: each user message's attachment
/// list becomes `content` parts, and the list itself is not sent. Attachments on a non-user message are ignored
/// (only the person's own message carries files).
pub fn request_messages(messages: &[Value], images: bool, model: &str) -> Result<Vec<Value>, Refusal> {
    let mut out = Vec::with_capacity(messages.len());
    for m in messages {
        let role = m.get("role").and_then(Value::as_str).unwrap_or("user");
        let content = m.get("content").cloned().unwrap_or_else(|| json!(""));
        let mut msg = json!({ "role": role, "content": content });
        if role == "user" {
            let atts = parse_attachments(m, images, model)?;
            if !atts.is_empty() {
                let text = m.get("content").and_then(Value::as_str).unwrap_or("");
                msg["content"] = openai_content(text, &atts);
            }
        }
        out.push(msg);
    }
    Ok(out)
}

/// Where the model's pictures come from, as the page's notice words it (`text`, `native_pack`, ...): the label the
/// library card and the prepare plan use, so the composer and the card cannot disagree about what a model sees.
pub fn vision_label(state: &MultimodalState) -> &'static str {
    if state.kind == VisionKind::NativePack {
        // a pack whose own files hold the tower: the engine reads pictures itself
        if state.understands_images {
            return "native_pack";
        }
        // a pack nobody could read is not a text-only pack: it is nothing known
        if state.pack_vision == Some(crate::vision::PackVision::Unknown) {
            return "native_pack_unknown";
        }
    }
    state.label()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vision::{MultimodalState, VisionKind};

    fn state(understands: bool, present: bool, kind: VisionKind) -> MultimodalState {
        MultimodalState { understands_images: understands, turned_off: false, projector_present: present, projector_fetchable: false, kind, projector: None, pack_vision: None }
    }

    /// A native pack state with the given facts of its own files.
    fn pack(understands: bool, tower: crate::vision::PackVision) -> MultimodalState {
        MultimodalState { understands_images: understands, turned_off: false, projector_present: false, projector_fetchable: false, kind: VisionKind::NativePack, projector: None, pack_vision: Some(tower) }
    }

    fn text_file(name: &str, body: &str, size: u64) -> Value {
        json!({ "kind": "text", "name": name, "size": size, "mime": "text/plain", "text": body })
    }

    fn image_file(name: &str, payload: &str, size: u64) -> Value {
        json!({ "kind": "image", "name": name, "size": size, "mime": "image/png", "url": format!("data:image/png;base64,{payload}") })
    }

    #[test]
    fn a_model_accepts_pictures_only_when_its_launch_really_gives_it_sight() {
        // a GGUF vision model with its projector beside the weights: pictures are on
        assert!(accepts_images(&state(true, true, VisionKind::Projector)));
        // the same model without the projector: the library card's warning case, and the chat refuses
        assert!(!accepts_images(&state(true, false, VisionKind::Projector)));
        // a native pack whose own files hold the tower reads pictures through the engine, so no projector file is needed
        assert!(accepts_images(&pack(true, crate::vision::PackVision::Tower)));
        // a pack that states no tower, and one nobody could read, are not vision packs (issue #282)
        assert!(!accepts_images(&pack(false, crate::vision::PackVision::NoTower)));
        assert!(!accepts_images(&pack(false, crate::vision::PackVision::Unknown)));
        // a text model
        assert!(!accepts_images(&state(false, false, VisionKind::Projector)));
        // the user turned vision off: a choice, not a missing file, and still text-only for the chat
        let off = MultimodalState { turned_off: true, ..state(true, true, VisionKind::Projector) };
        assert!(!accepts_images(&off));
        assert_eq!(vision_label(&pack(true, crate::vision::PackVision::Tower)), "native_pack");
        assert_eq!(vision_label(&pack(false, crate::vision::PackVision::NoTower)), "text");
        assert_eq!(vision_label(&pack(false, crate::vision::PackVision::Unknown)), "native_pack_unknown");
        assert_eq!(vision_label(&state(false, false, VisionKind::Projector)), "text");
    }

    /// The request and the running engine's own answer are two facts (issue #282): an engine that says `text` only
    /// refuses pictures even when the launch asked for them, and an engine that says nothing is neither a refusal nor
    /// a proof.
    #[test]
    fn the_running_engines_own_answer_is_read_before_a_picture_is_sent() {
        use crate::modality::{InputModalities, RunVision};
        let asked = pack(true, crate::vision::PackVision::Tower);
        assert!(accepts_images_for_run(&asked, &RunVision { requested: true, engine: InputModalities::TextAndImages }));
        assert!(!accepts_images_for_run(&asked, &RunVision { requested: true, engine: InputModalities::Text }));
        // an engine that states no modalities is not a refusal ...
        assert!(accepts_images_for_run(&asked, &RunVision { requested: true, engine: InputModalities::Unknown }));
        // ... and a pack nobody asked pictures of is refused whatever the engine says
        let not_asked = pack(false, crate::vision::PackVision::NoTower);
        for engine in [InputModalities::Text, InputModalities::TextAndImages, InputModalities::Unknown] {
            assert!(!accepts_images_for_run(&not_asked, &RunVision { requested: false, engine }), "{engine:?}");
        }
    }

    #[test]
    fn a_picture_on_a_model_that_cannot_see_is_refused_before_sending() {
        let msg = json!({ "role": "user", "content": "what is this?", "attachments": [image_file("shot.png", "AAAA", 3)] });
        let r = parse_attachments(&msg, false, "Llama-3.3-8B").unwrap_err();
        assert_eq!(r, Refusal::ImagesRefused { model: "Llama-3.3-8B".into() });
        let coded = r.coded();
        assert_eq!(coded.code, Code::ChatVisionRequired);
        assert_eq!(coded.params["model"], "Llama-3.3-8B");
        // the same message on a model that can see goes through
        assert!(parse_attachments(&msg, true, "Qwen-VL").is_ok());
    }

    /// It used to end after 256 KB, a third of what fits into a context of 256K tokens.
    #[test]
    fn a_text_file_is_sent_whole() {
        for body in ["b".repeat(700_000), "汉".repeat(200_000)] {
            let atts = parse_attachments(&json!({ "role": "user", "content": "", "attachments": [text_file("a.txt", &body, body.len() as u64)] }), false, "m").unwrap();
            assert_eq!(openai_content("", &atts)[0]["text"], format!("[File: a.txt ({} bytes)]\n{body}\n", body.len()));
        }
    }

    #[test]
    fn a_kept_file_is_told_by_a_parameter_that_an_older_plinth_passes_over() {
        assert!(is_kept("text/plain; plinth=kept") && is_kept("text/markdown;charset=utf-8;plinth=kept"));
        assert!(!is_kept("text/plain") && !is_kept("text/plain; plinth=part") && !is_kept("plinth=kept"));
        assert!(is_read_in_parts("text/plain; plinth=kept; read=all") && !is_read_in_parts("text/plain; plinth=kept") && !is_read_in_parts("text/plain; read=all"));
        assert_eq!(kind_of("report.pdf.txt", "text/plain; plinth=kept"), Some(Kind::Text));
        // a name without an extension: the type alone says what it is, whatever parameters it has
        assert_eq!(kind_of("notes", "text/plain; plinth=kept"), Some(Kind::Text));
        assert_eq!(kind_of("notes", "Text/Plain;charset=utf-8"), Some(Kind::Text));
        assert_eq!(kind_of("pasted", "image/png; x=1"), Some(Kind::Image));
    }

    #[test]
    fn an_oversized_file_is_refused_with_its_size_and_the_limit() {
        let msg = json!({ "role": "user", "content": "", "attachments": [text_file("huge.txt", "x", MAX_TEXT_FILE_BYTES + 1)] });
        let r = parse_attachments(&msg, false, "m").unwrap_err();
        assert_eq!(r, Refusal::TooLarge { name: "huge.txt".into(), size: MAX_TEXT_FILE_BYTES + 1, limit: MAX_TEXT_FILE_BYTES });
        assert_eq!(r.coded().code, Code::ChatAttachmentSize);

        // an image over the picture limit is refused too, and the payload is measured as well as the claim
        let msg = json!({ "role": "user", "content": "", "attachments": [image_file("big.png", "AAAA", MAX_IMAGE_BYTES + 1)] });
        assert!(matches!(parse_attachments(&msg, true, "m"), Err(Refusal::ImageTooLarge { .. })));
        let payload = "A".repeat((MAX_IMAGE_BYTES as usize / 3 + 8) * 4);
        let lying = json!({ "role": "user", "content": "", "attachments": [image_file("lie.png", &payload, 10)] });
        assert!(matches!(parse_attachments(&lying, true, "m"), Err(Refusal::ImageTooLarge { .. })));
    }

    /// Issue #781: one picture over the picture limit is its own refusal, with its own words, because the composer makes
    /// a smaller copy of it before it sends. A picture at the limit is not one, whatever its name or type.
    #[test]
    fn one_picture_over_the_picture_limit_is_its_own_refusal() {
        let msg = json!({ "role": "user", "content": "look", "attachments": [image_file("photo.png", "AAAA", MAX_IMAGE_BYTES + 1)] });
        let r = parse_attachments(&msg, true, "m").unwrap_err();
        assert_eq!(r, Refusal::ImageTooLarge { name: "photo.png".into(), size: MAX_IMAGE_BYTES + 1, limit: MAX_IMAGE_BYTES });
        let coded = r.coded();
        assert_eq!(coded.code, Code::ChatImageTooLarge);
        assert_eq!((coded.params["name"].as_str(), coded.params["size"].as_u64(), coded.params["limit"].as_u64()), (Some("photo.png"), Some(MAX_IMAGE_BYTES + 1), Some(MAX_IMAGE_BYTES)));
        // a picture at the limit is sent, and a text file over its own limit keeps the older refusal and its code
        assert!(parse_attachments(&json!({ "role": "user", "content": "", "attachments": [image_file("edge.png", "AAAA", MAX_IMAGE_BYTES)] }), true, "m").is_ok());
        let text = parse_attachments(&json!({ "role": "user", "content": "", "attachments": [text_file("huge.txt", "x", MAX_TEXT_FILE_BYTES + 1)] }), false, "m").unwrap_err();
        assert_eq!(text.coded().code, Code::ChatAttachmentSize, "a text file is not a picture");
    }

    /// Issue #781, the other limit: every picture of a conversation is within the picture limit, and the conversation
    /// itself is what makes the request too large for the gateway. The refusal names the request, the limit, and the
    /// pictures that are responsible for it, so the sentence can say what to do about the conversation.
    #[test]
    fn a_request_over_the_gateway_limit_is_refused_for_its_pictures_and_not_for_one_file() {
        // Four pictures of 1 MiB each: each is far inside the 10 MB picture limit, and together they are over a 4 MiB
        // budget. A payload that stands for exactly 1 MiB: 349525 whole groups plus one byte, which base64 writes as
        // two more characters and two padding.
        let megabyte = format!("{}==", "A".repeat(1_398_102));
        assert_eq!(base64_bytes(&megabyte), 1024 * 1024);
        let picture = || json!({ "type": "image_url", "image_url": { "url": format!("data:image/png;base64,{megabyte}") } });
        let body = json!({ "model": "m", "messages": [
            { "role": "user", "content": "first" },
            { "role": "user", "content": [picture(), picture()] },
            { "role": "assistant", "content": "answer" },
            { "role": "user", "content": [picture(), picture()] },
        ] });
        // the pictures themselves are accepted one by one ...
        for i in 0..4 {
            let msg = json!({ "role": "user", "content": "", "attachments": [image_file(&format!("p{i}.png"), &megabyte, 1024 * 1024)] });
            assert!(parse_attachments(&msg, true, "m").is_ok(), "picture {i} is within the picture limit");
        }
        // ... and the request that carries them is over a 4 MiB budget, which is what the gateway's own limit does.
        let over = over_budget(&body, 4 << 20).expect("six pictures of 1 MiB do not fit in 4 MiB");
        assert_eq!(over.limit, 4 << 20);
        assert_eq!((over.pictures, over.bytes), (4, 4 * 1024 * 1024), "the four picture parts, and the bytes they stand for");
        assert!(over.size > over.limit, "the request itself is {} bytes", over.size);
        let coded = over.refusal().coded();
        assert_eq!(coded.code, Code::ChatImageHistory);
        assert_eq!(coded.params["pictures"], json!(4));
        assert_eq!(coded.params["bytes"], json!(4 * 1024 * 1024));
        assert_eq!(coded.params["limit"], json!(4 << 20));
        // the same request inside a bigger budget is not refused at all, and one byte under it is
        let exact = serde_json::to_vec(&body).unwrap().len() as u64;
        assert!(over_budget(&body, exact).is_none(), "a request at the gateway limit is allowed");
        assert!(over_budget(&body, exact - 1).is_some(), "one byte over the gateway limit is refused");
        assert!(over_budget(&body, 64 << 20).is_none());
        // a request with no pictures is over the limit too, but it is not blamed on image history: the gateway keeps
        // its own bare refusal for it
        let plain = json!({ "model": "m", "messages": [{ "role": "user", "content": "x".repeat(4096) }] });
        assert!(over_budget(&plain, 1024).is_none(), "no pictures, no image-history sentence");
        assert!(over_budget(&plain, 1 << 20).is_none());
    }

    /// The pictures of a request are counted where they are: in the parts of a message, in either shape, and never in a
    /// message whose content is a plain string. A `data:` URL that is not base64 is not a picture's payload.
    #[test]
    fn the_pictures_of_a_request_are_counted_in_both_request_shapes() {
        let openai = json!({ "messages": [{ "role": "user", "content": [
            { "type": "text", "text": "look" },
            { "type": "image_url", "image_url": { "url": "data:image/png;base64,AAAA" } },
            { "type": "image_url", "image_url": { "url": "https://example.com/a.png" } }
        ] }, { "role": "user", "content": "plain text, no pictures" }] });
        assert_eq!(picture_weight(&openai), (1, 3), "one base64 picture of 3 bytes; a URL is not a payload here");
        let anthropic = json!({ "messages": [{ "role": "user", "content": [
            { "type": "image", "source": { "type": "base64", "media_type": "image/png", "data": "AAAA" } }
        ] }] });
        assert_eq!(picture_weight(&anthropic), (1, 3));
        assert_eq!(picture_weight(&json!({ "messages": [] })), (0, 0));
        // one byte is two characters of padding: `QQ==` is one byte, and padding is never counted as a byte
        assert_eq!(payload_bytes("data:image/webp;base64,QQ=="), Some(1));
        assert_eq!(base64_bytes(""), 0);
        assert_eq!(payload_bytes("not a data URL"), None);
    }

    /// Issue #781: nothing here rewrites a picture. An animation and a transparent picture cross the boundary as the
    /// bytes that were sent, so whatever the composer decided to do with them, the backend cannot undo it silently.
    #[test]
    fn an_animation_and_a_transparent_picture_cross_unchanged() {
        // A real 2-frame GIF (two 1x1 frames, 66 bytes): the backend measures it and sends it as it is. The declared
        // size is the file's own bytes, which is what the page reports for it — not the length of its base64.
        const GIF: &str = "R0lGODlhAQABAPAAAAD/AAAA/yH5BAAKAAAALAAAAAABAAEAAAICTAEAIfkEAAoAAAAsAAAAAAEAAQAAAgJMAQA7";
        let url = format!("data:image/gif;base64,{GIF}");
        let msg = json!({ "role": "user", "content": "look", "attachments": [{ "name": "spin.gif", "size": base64_bytes(GIF), "mime": "image/gif", "url": url }] });
        let atts = parse_attachments(&msg, true, "m").unwrap();
        assert_eq!((atts[0].mime.as_str(), atts[0].body.as_str()), ("image/gif", url.as_str()), "the animation is not flattened");
        assert_eq!((base64_bytes(GIF), atts[0].size), (66, 66), "the whole file is measured, both frames and all");
        // A real 1x1 transparent PNG (colour type 6, a pixel of 255,0,0,0): its bytes travel the same way.
        const PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR4nGP4z8DAAAAEAQEARwbK3gAAAABJRU5ErkJggg==";
        let url = format!("data:image/png;base64,{PNG}");
        let msg = json!({ "role": "user", "content": "look", "attachments": [{ "name": "clear.png", "size": base64_bytes(PNG), "mime": "image/png", "url": url }] });
        let atts = parse_attachments(&msg, true, "m").unwrap();
        assert_eq!(atts[0].body, url, "the transparent picture is not flattened onto a background");
        assert_eq!(atts[0].size, base64_bytes(PNG));
    }

    #[test]
    fn only_text_and_pictures_are_sent_in_this_stage() {
        for name in ["scan.pdf", "report.docx", "sheet.xlsx", "song.mp3", "clip.mp4", "data.zip", "program.exe"] {
            assert_eq!(kind_of(name, "application/octet-stream"), None, "{name}");
        }
        let msg = json!({ "role": "user", "content": "", "attachments": [json!({ "name": "scan.pdf", "size": 10, "mime": "application/pdf" })] });
        assert_eq!(parse_attachments(&msg, true, "m").unwrap_err(), Refusal::Unsupported { name: "scan.pdf".into() });
        // the same file cannot get in by claiming to be text either: the name decides
        let lying = json!({ "role": "user", "content": "", "attachments": [json!({ "name": "scan.pdf", "size": 10, "mime": "text/plain", "text": "not pdf" })] });
        assert!(matches!(parse_attachments(&lying, true, "m"), Err(Refusal::Unsupported { .. })));
        // the text stage's own formats are understood by name, extension or MIME type
        assert_eq!(kind_of("README.md", ""), Some(Kind::Text));
        assert_eq!(kind_of("main.rs", ""), Some(Kind::Text));
        assert_eq!(kind_of("Makefile", ""), Some(Kind::Text));
        assert_eq!(kind_of("notes", "text/plain"), Some(Kind::Text));
        assert_eq!(kind_of("shot.PNG", ""), Some(Kind::Image));
        // SVG is markup, so it goes in as text rather than as a picture no engine could decode
        assert_eq!(kind_of("logo.svg", "image/svg+xml"), Some(Kind::Text));
        assert_eq!(kind_of("pasted-image", "image/png"), Some(Kind::Image));
    }

    #[test]
    fn openai_parts_carry_the_text_the_files_and_the_picture() {
        let atts = parse_attachments(
            &json!({ "role": "user", "content": "look", "attachments": [
                text_file("main.rs", "fn main() {}", 12),
                image_file("shot.png", "AAAA", 3)
            ] }),
            true,
            "m",
        )
        .unwrap();
        let c = openai_content("look", &atts);
        let parts = c.as_array().unwrap();
        assert_eq!(parts[0], json!({ "type": "text", "text": "look" }));
        assert_eq!(parts[1]["type"], "text");
        assert!(parts[1]["text"].as_str().unwrap().starts_with("[File: main.rs (12 bytes)]\nfn main() {}"));
        assert_eq!(parts[2], json!({ "type": "image_url", "image_url": { "url": "data:image/png;base64,AAAA" } }));
        // nothing attached: the plain string the engine has always received
        assert_eq!(openai_content("hello", &[]), json!("hello"));
    }

    #[test]
    fn a_real_png_crosses_the_attachment_boundary_and_the_size_boundary_still_refuses() {
        // A real 1x1 RGBA PNG: 70 bytes, valid IHDR/IDAT/IEND CRCs and decompressible IDAT (not just a name).
        const PNG_B64: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";
        let pad = PNG_B64.chars().rev().take_while(|c| *c == '=').count();
        let bytes = (PNG_B64.len() / 4 * 3 - pad) as u64;
        let url = format!("data:image/png;base64,{PNG_B64}");
        let image = |declared: u64| json!({ "kind": "image", "name": "shot.png", "size": declared, "mime": "image/png", "url": url });
        // the declared size at the limit is accepted; one byte over is refused before anything is sent
        let msg = json!({ "role": "user", "content": "look", "attachments": [image(MAX_IMAGE_BYTES)] });
        let atts = parse_attachments(&msg, true, "m").unwrap();
        assert_eq!((atts[0].kind, atts[0].mime.as_str(), atts[0].body.as_str()), (Kind::Image, "image/png", url.as_str()));
        assert_eq!(atts[0].size, MAX_IMAGE_BYTES);
        let parts = openai_content("look", &atts);
        assert_eq!(parts[1], json!({ "type": "image_url", "image_url": { "url": url } }));
        let over = json!({ "role": "user", "content": "look", "attachments": [image(MAX_IMAGE_BYTES + 1)] });
        // issue #781: one picture over the picture limit is its own refusal, not the text file's
        assert!(matches!(parse_attachments(&over, true, "m"), Err(Refusal::ImageTooLarge { name, size, limit }) if name == "shot.png" && size == MAX_IMAGE_BYTES + 1 && limit == MAX_IMAGE_BYTES));
        // the bytes are the real PNG, whose decoded length is what the page reports for this file
        assert_eq!((PNG_B64.len(), pad, bytes), (96, 2, 70));
        let msg = json!({ "role": "user", "content": "look", "attachments": [image(bytes)] });
        let atts = parse_attachments(&msg, true, "m").unwrap();
        assert_eq!(atts[0].size, bytes, "base64 padding is not counted as picture bytes: {atts:?}");
        assert_eq!(atts[0].body, url, "the real PNG bytes travel unchanged: {atts:?}");
        // a picture is refused when the run may not carry pictures, whatever its bytes are
        assert_eq!(parse_attachments(&msg, false, "Qwen").unwrap_err(), Refusal::ImagesRefused { model: "Qwen".into() });
    }

    #[test]
    fn anthropic_blocks_split_the_data_url_into_a_base64_source() {
        let atts = parse_attachments(
            &json!({ "role": "user", "content": "look", "attachments": [
                image_file("shot.png", "AAAA", 3),
                text_file("notes.md", "# hi", 4)
            ] }),
            true,
            "m",
        )
        .unwrap();
        let c = anthropic_content("look", &atts);
        assert_eq!(c[0], json!({ "type": "text", "text": "look" }));
        assert_eq!(c[1], json!({ "type": "image", "source": { "type": "base64", "media_type": "image/png", "data": "AAAA" } }));
        assert_eq!(c[2]["type"], "text");
        assert!(c[2]["text"].as_str().unwrap().contains("# hi"));
        assert_eq!(anthropic_content("hello", &[]), json!("hello"));
        // the gateway's own translation reads this shape into an image_url part (see gateway::anthropic)
        let chat = crate::gateway::anthropic::to_chat_request(&json!({ "model": "m", "messages": [{ "role": "user", "content": c }] }), "alias").unwrap();
        assert_eq!(chat["messages"][0]["content"][1]["image_url"]["url"], "data:image/png;base64,AAAA");
    }

    #[test]
    fn a_conversation_keeps_its_roles_and_drops_the_attachment_list() {
        let messages = vec![
            json!({ "role": "user", "content": "first" }),
            json!({ "role": "assistant", "content": "answer" }),
            json!({ "role": "user", "content": "and this", "attachments": [text_file("a.txt", "x", 1)] }),
        ];
        let out = request_messages(&messages, false, "m").unwrap();
        assert_eq!(out.len(), 3);
        assert_eq!(out[0], json!({ "role": "user", "content": "first" }));
        assert_eq!(out[1], json!({ "role": "assistant", "content": "answer" }));
        assert!(out[2]["content"].is_array());
        assert!(out[2].get("attachments").is_none(), "the page's own field is not sent to the engine: {}", out[2]);
        // a refusal anywhere stops the whole request: nothing is sent with a picture the model cannot see
        let bad = vec![json!({ "role": "user", "content": "x" }), json!({ "role": "user", "content": "y", "attachments": [image_file("a.png", "AAAA", 3)] })];
        assert!(request_messages(&bad, false, "m").is_err());
        // a message with no attachments and no text is passed as it was
        assert_eq!(request_messages(&[json!({ "role": "user", "content": "" })], false, "m").unwrap()[0]["content"], json!(""));
    }

    #[test]
    fn a_data_url_that_is_not_one_is_refused() {
        for bad in ["", "https://example.com/a.png", "data:image/png,abc", "data:;base64,abc", "data:image/png;base64,"] {
            let msg = json!({ "role": "user", "content": "", "attachments": [json!({ "name": "a.png", "size": 3, "mime": "image/png", "url": bad })] });
            assert!(matches!(parse_attachments(&msg, true, "m"), Err(Refusal::Malformed { .. })), "{bad}");
        }
        assert_eq!(split_data_url("data:image/webp;base64,AAAA"), Some(("image/webp", "AAAA")));
    }

    #[test]
    fn a_message_without_attachments_is_untouched() {
        assert!(parse_attachments(&json!({ "role": "user", "content": "hi" }), false, "m").unwrap().is_empty());
        assert!(parse_attachments(&json!({ "role": "user", "content": "hi", "attachments": [] }), false, "m").unwrap().is_empty());
    }
}
