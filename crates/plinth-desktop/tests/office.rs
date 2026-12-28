//! Office files read by the real program started again (src/office.rs): what comes back, and that a bad file or a reading process
//! that dies is only an answer. The files are made here; no window is opened and nothing is written to the disk.

use plinth_desktop_lib::office::{read, Failed, Part, Text};
use std::{io::Write, path::Path, time::Duration};

const PLINTH: &str = env!("CARGO_BIN_EXE_plinth-desktop");

fn package(parts: &[(&str, &str)]) -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for (name, text) in parts {
        zip.start_file(*name, zip::write::SimpleFileOptions::default()).unwrap();
        zip.write_all(text.as_bytes()).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

const REL: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const PACK: &str = "http://schemas.openxmlformats.org/package/2006";

fn letter() -> Vec<u8> {
    package(&[
        ("[Content_Types].xml", &format!(r#"<Types xmlns="{PACK}/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/></Types>"#)),
        ("_rels/.rels", &format!(r#"<Relationships xmlns="{PACK}/relationships"><Relationship Id="r" Type="{REL}/officeDocument" Target="word/document.xml"/></Relationships>"#)),
        ("word/document.xml", r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p><w:r><w:t>第一段</w:t></w:r></w:p></w:body></w:document>"#),
    ])
}

/// Two sheets, the second one hidden and with `rows` rows. C1, E1 and F1 have a formula and no result, in the ways it is written;
/// the result of G1 is an empty text.
fn workbook(rows: usize) -> Vec<u8> {
    let main = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
    let sheet = "application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml";
    let many: String = (1..=rows).map(|r| format!(r#"<row r="{r}"><c r="A{r}"><v>{r}</v></c></row>"#)).collect();
    package(&[
        ("[Content_Types].xml", &format!(r#"<Types xmlns="{PACK}/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/><Override PartName="/xl/worksheets/sheet1.xml" ContentType="{sheet}"/><Override PartName="/xl/worksheets/sheet2.xml" ContentType="{sheet}"/></Types>"#)),
        ("_rels/.rels", &format!(r#"<Relationships xmlns="{PACK}/relationships"><Relationship Id="r" Type="{REL}/officeDocument" Target="xl/workbook.xml"/></Relationships>"#)),
        ("xl/workbook.xml", &format!(r#"<workbook xmlns="{main}" xmlns:r="{REL}"><sheets><sheet name="支出" sheetId="1" r:id="a"/><sheet name="旧数据" sheetId="2" state="hidden" r:id="b"/></sheets></workbook>"#)),
        ("xl/_rels/workbook.xml.rels", &format!(r#"<Relationships xmlns="{PACK}/relationships"><Relationship Id="a" Type="{REL}/worksheet" Target="worksheets/sheet1.xml"/><Relationship Id="b" Type="{REL}/worksheet" Target="worksheets/sheet2.xml"/></Relationships>"#)),
        ("xl/worksheets/sheet1.xml", &format!(r#"<worksheet xmlns="{main}"><sheetData><row r="1"><c r="A1"><v>12300</v></c><c r="B1"><v>15800</v></c><c r="C1"><f>A1+B1</f><v></v></c><c r="D1"><f>A1*2</f><v>24600</v></c><c r="E1"><f>A1-B1</f><v /></c><c r="F1" t="str"><f>A1&amp;""</f></c><c r="G1" t="str"><f>""</f><v></v></c></row></sheetData></worksheet>"#)),
        ("xl/worksheets/sheet2.xml", &format!(r#"<worksheet xmlns="{main}"><sheetData>{many}</sheetData></worksheet>"#)),
    ])
}

async fn plinth(name: &str, bytes: &[u8]) -> Result<Text, Failed> {
    read(Path::new(PLINTH), name, bytes).await
}

#[tokio::test]
async fn a_file_comes_back_as_text() {
    let Text { parts, incomplete, no_result } = plinth("支出.xlsx", &workbook(2)).await.unwrap();
    assert!(!incomplete);
    assert_eq!(no_result, 3);
    let [Part { name, hidden: false, text }, old] = &parts[..] else { panic!("{parts:?}") };
    assert_eq!(name.as_deref(), Some("支出"));
    assert!(text.contains("| 12300 | 15800 |  | 24600 |"), "{text}");
    assert!(old.hidden && old.text.contains("旧数据"), "{old:?}");
    // every row of a long sheet
    let long = plinth("a.xlsx", &workbook(12_000)).await.unwrap();
    assert!(!long.incomplete && long.parts[1].text.ends_with("\n| 12000 |"));
    // also under the name of the old format
    for name in ["信.docx", "信.doc"] {
        assert_eq!(plinth(name, &letter()).await.unwrap().parts[0].text.trim(), "第一段");
    }
}

#[tokio::test]
async fn a_bad_file_and_a_dead_reader_are_only_an_answer() {
    let book = workbook(100);
    for (name, bytes) in [("a.xlsx", &book[..book.len() / 2]), ("a.docx", b"junk"), ("a.doc", b"<html>"), ("a.ppt", b""), ("a.pdf", b"%PDF")] {
        assert_eq!(plinth(name, bytes).await, Err(Failed::Unreadable), "{name}");
    }
    let locked = [&[0xd0, 0xcf, 0x11, 0xe0, 0xa1, 0xb1, 0x1a, 0xe1][..], &[0; 2000]].concat();
    assert_eq!(plinth("a.xlsx", &locked).await, Err(Failed::Password));
    // this test program takes the arguments for the name of a test, finds none and ends without an answer
    assert_eq!(read(&std::env::current_exe().unwrap(), "a.xlsx", &book).await, Err(Failed::Unreadable));
    assert_eq!(read(Path::new("no-such-program"), "a.xlsx", &book).await, Err(Failed::Unreadable));
    // a reading that is stopped makes room for the next one
    let long = workbook(300_000);
    assert!(tokio::time::timeout(Duration::from_millis(100), plinth("a.xlsx", &long)).await.is_err());
    assert!(plinth("a.xlsx", &book).await.is_ok());
}
