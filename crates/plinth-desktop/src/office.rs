//! The text of a Word, Excel or PowerPoint file, read by a process of its own.
//!
//! A file from somewhere else can make a parser overflow its stack or run out of memory. That ends the process it runs in, and
//! nothing inside that process can stop it. In Plinth itself it would take the replies in progress and the running models with it.
//! So the file is read by the same program started again with [`ARG`], and stopping the reading means ending that process.
//!
//! The file goes to it through its standard input and the text comes back through its standard output: nothing is written to the
//! disk. The input stays open while Plinth waits, so a Plinth that quits or is killed takes the reader with it.

use office_oxide::{doc::DocError, limits, ppt::PptError, xls::XlsError, Document, DocumentFormat, DocumentIR, OfficeError};
use serde::{Deserialize, Serialize};
use std::{
    io::{Cursor, Read, Write},
    path::Path,
    process::Stdio,
    sync::Arc,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// The most text of one sheet or file. The store keeps no longer one (`MAX_FILE_BYTES`), and it is some thirty times what a context
/// of 256K tokens holds. Without it, a sheet of a million rows with something in its last column is hundreds of megabytes of `|`.
const MOST: usize = plinth_chatstore::MAX_FILE_BYTES;

/// First argument of the reading process; the second one is the extension of the file.
pub const ARG: &str = "__plinth-office";

/// What a file says.
#[derive(Debug, PartialEq, Serialize, Deserialize)]
pub struct Text {
    /// The sheets of a workbook, the slides of a presentation; a Word file is one part.
    pub parts: Vec<Part>,
    /// Something of the file could not be read, or was left out because it was too much.
    pub incomplete: bool,
    /// How many cells of a workbook have a formula whose result is not in the file: programs that write a workbook without
    /// calculating it leave it out. The text has the formula in their place, or nothing.
    pub no_result: usize,
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
pub struct Part {
    /// The name of the sheet or the title of the slide.
    pub name: Option<String>,
    /// The sheet or slide is hidden in the file.
    pub hidden: bool,
    /// Markdown.
    pub text: String,
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
pub enum Failed {
    /// It opens only with a password.
    Password,
    /// It is damaged, is something else than its name says, or was too much for the reading process.
    Unreadable,
}

fn format_of(name: &str) -> Option<DocumentFormat> {
    DocumentFormat::from_path(Path::new(name))
}

/// Whether the name is one of a Word, Excel or PowerPoint file.
pub fn is_office(name: &str) -> bool {
    format_of(name).is_some()
}

/// Has `exe`, which is Plinth, read the file. Dropping the future ends the reading process.
pub async fn read(exe: &Path, name: &str, bytes: &[u8]) -> Result<Text, Failed> {
    // One at a time: ten files that are dropped together would otherwise take ten times the memory at once.
    static ONE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _one = ONE.lock().await;
    let format = format_of(name).ok_or(Failed::Unreadable)?;
    let mut command = tokio::process::Command::new(exe);
    command.arg(ARG).arg(format.extension()).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).kill_on_drop(true);
    #[cfg(windows)]
    command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    let mut child = command.spawn().map_err(|_| Failed::Unreadable)?;
    let (mut input, mut output) = (child.stdin.take().expect("piped"), child.stdout.take().expect("piped"));
    let mut answer = Vec::new();
    // a process that ended early closes both pipes, and its answer is missing or cut
    let _ = input.write_all(&(bytes.len() as u64).to_le_bytes()).await;
    let _ = input.write_all(bytes).await;
    let _ = input.flush().await;
    let _ = output.read_to_end(&mut answer).await;
    let _ = child.wait().await;
    drop(input);
    serde_json::from_slice(&answer).unwrap_or(Err(Failed::Unreadable))
}

/// Call early in `main`. In a process that was started to read a file, reads it and returns the exit code; otherwise `None`.
pub fn maybe_run() -> Option<i32> {
    let mut args = std::env::args_os().skip(1);
    if args.next()? != ARG {
        return None;
    }
    let format = args.next().and_then(|e| DocumentFormat::from_extension(e.to_str()?));
    Some(match format.map(answer) {
        Some(Ok(())) => 0,
        _ => 1,
    })
}

fn answer(format: DocumentFormat) -> std::io::Result<()> {
    let (mut length, mut bytes) = ([0; 8], Vec::new());
    {
        let mut input = std::io::stdin().lock();
        input.read_exact(&mut length)?;
        input.take(u64::from_le_bytes(length)).read_to_end(&mut bytes)?;
    }
    std::thread::spawn(|| {
        let _ = std::io::stdin().read(&mut [0]);
        std::process::exit(1); // nobody waits for the text any more
    });
    // the main thread of a Windows program has a stack of 1 MB, which is little for deeply nested tables
    let text = std::thread::Builder::new().stack_size(16 << 20).spawn(move || text(bytes.into(), format))?.join().unwrap_or(Err(Failed::Unreadable));
    let mut output = std::io::stdout();
    output.write_all(&serde_json::to_vec(&text)?)?;
    output.flush()
}

fn text(bytes: Arc<[u8]>, named: DocumentFormat) -> Result<Text, Failed> {
    use DocumentFormat::*;
    // Files get the wrong one of `.doc` and `.docx`: what is in them decides. A new format with a password is an old container
    // around the encrypted file, and there is no old document in it.
    let old_container = bytes.starts_with(&[0xd0, 0xcf, 0x11, 0xe0]);
    let format = match named {
        Docx if old_container => Doc,
        Xlsx if old_container => Xls,
        Pptx if old_container => Ppt,
        _ if bytes.starts_with(b"PK") => named.ooxml_upgrade().unwrap_or(named),
        _ => named,
    };
    limits::set_max_text_chars(MOST);
    let doc = Document::from_reader(Cursor::new(bytes.clone()), format).map_err(|e| match e {
        OfficeError::Doc(DocError::Encrypted) | OfficeError::Xls(XlsError::Encrypted) | OfficeError::Ppt(PptError::Encrypted) => Failed::Password,
        _ if format != named && old_container => Failed::Password,
        _ => Failed::Unreadable,
    })?;
    let mut incomplete = doc.damage().iter().any(|d| d.is_loss());
    let parts = if let Some(book) = doc.as_xlsx() {
        book.sheets_ir()
            .enumerate()
            .map(|(i, sheet)| {
                incomplete |= sheet.text_truncated;
                let mut part = part(sheet.section);
                // that way of the library ends after 10,000 rows and says so only in the text; the other one leaves out comments
                if book.worksheets.get(i).is_some_and(|w| w.rows.len() > 10_000) {
                    part.text = book.sheet_to_markdown(i).unwrap_or_default();
                    incomplete |= part.text.len() + (64 << 10) > MOST;
                }
                part
            })
            .collect()
    } else if matches!(doc.format(), Docx | Doc) {
        vec![Part { name: None, hidden: false, text: doc.to_markdown() }]
    } else {
        let ir = doc.to_ir();
        incomplete |= ir.metadata.text_truncated;
        ir.sections.into_iter().map(part).collect()
    };
    Ok(Text { parts, incomplete, no_result: if doc.as_xlsx().is_some() { without_result(bytes) } else { 0 } })
}

/// The library reads `<v></v>` as an empty text, which is also what a formula like `=IF(A1="","",A1)` gives (`t="str"`), so the
/// cells are counted in the sheets themselves.
fn without_result(book: Arc<[u8]>) -> usize {
    let cell = regex::bytes::Regex::new(r#"<(?:\w+:)?c\b([^>]*)>\s*<(?:\w+:)?f\b(?:[^>]*/>|[^>]*>[^<]*</(?:\w+:)?f>)\s*(<(?:\w+:)?v\s*/>|<(?:\w+:)?v>\s*</(?:\w+:)?v>)?\s*</(?:\w+:)?c>"#).expect("a fixed pattern");
    let Ok(mut zip) = zip::ZipArchive::new(Cursor::new(book)) else { return 0 };
    let mut count = 0;
    // the library has read no sheet that is larger, and one can be made to unpack to any size
    for i in 0..zip.len() {
        let (Ok(part), mut xml) = (zip.by_index(i), Vec::new()) else { continue };
        if part.name().is_ok_and(|n| n.starts_with("xl/worksheets/") && n.ends_with(".xml")) && part.take(limits::max_part_bytes()).read_to_end(&mut xml).is_ok() {
            count += cell.captures_iter(&xml).filter(|c| c.get(2).is_none() || !c[1].windows(7).any(|w| w == br#"t="str""#)).count();
        }
    }
    count
}

fn part(section: office_oxide::ir::Section) -> Part {
    let (name, hidden) = (section.title.clone(), section.hidden);
    Part { name, hidden, text: DocumentIR { sections: vec![section], ..Default::default() }.to_markdown() }
}
