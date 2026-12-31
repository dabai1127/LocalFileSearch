use crate::parse::{split_lines, xml_paragraphs, Chunk, MAX_CHUNKS};
use calamine::{open_workbook, Cell, Data, DataRef, Reader as _, Xlsx};
use quick_xml::{
    events::{BytesStart, Event},
    Reader,
};
use std::{
    collections::HashMap,
    fs::File,
    io::{BufReader, Read},
    path::Path,
};
use zip::ZipArchive;

const MAX_CELLS: usize = 12_000;
const MAX_SLIDES: usize = 300;
const MAX_PART_BYTES: u64 = 16 * 1024 * 1024;
const MAX_WORKBOOK_EXPANSION: u64 = 96 * 1024 * 1024;

pub(crate) fn cell_address(row: u32, column: u32) -> String {
    let mut number = column + 1;
    let mut letters = Vec::new();
    while number > 0 {
        number -= 1;
        letters.push(char::from(b'A' + (number % 26) as u8));
        number /= 26;
    }
    format!("{}{}", letters.iter().rev().collect::<String>(), row + 1)
}

pub fn cell_position(value: &str) -> Option<(u32, u32)> {
    let breakpoint = value.find(|character: char| character.is_ascii_digit())?;
    let letters = &value[..breakpoint];
    if letters.is_empty()
        || letters.len() > 3
        || !letters
            .bytes()
            .all(|character| character.is_ascii_uppercase())
    {
        return None;
    }
    let column = letters
        .bytes()
        .fold(0, |value, character| {
            value * 26 + u32::from(character - b'A' + 1)
        })
        .checked_sub(1)?;
    let row = value[breakpoint..].parse::<u32>().ok()?.checked_sub(1)?;
    Some((row, column))
}

#[derive(serde::Serialize)]
pub struct SheetCell {
    pub address: String,
    pub value: String,
    pub selected: bool,
}
#[derive(serde::Serialize)]
pub struct SheetRow {
    pub number: u32,
    pub cells: Vec<SheetCell>,
}

pub fn sheet_context(
    path: &Path,
    sheet: &str,
    row: u32,
    column: u32,
) -> crate::index::Result<Vec<SheetRow>> {
    if std::fs::metadata(path)?.len() > 16 * 1024 * 1024 {
        return Err("工作簿超过预览上限".into());
    }
    verify_workbook(path)?;
    let mut workbook: Xlsx<BufReader<File>> = open_workbook(path)?;
    let mut reader = workbook.worksheet_cells_reader(sheet)?;
    let columns = column.saturating_sub(2)..=(column + 2).min(16_383);
    let rows: Vec<_> = (row.saturating_sub(3)..=(row + 3).min(1_048_575))
        .chain([0])
        .collect();
    let mut values = HashMap::new();
    while let Some(cell) = reader.next_cell()? {
        let (r, c) = cell.get_position();
        if rows.contains(&r) && columns.contains(&c) {
            values.insert(
                (r, c),
                Data::from(cell.get_value().clone())
                    .to_string()
                    .chars()
                    .take(900)
                    .collect(),
            );
        }
    }
    let mut rows = rows;
    rows.sort_unstable();
    rows.dedup();
    Ok(rows
        .into_iter()
        .map(|r| SheetRow {
            number: r + 1,
            cells: columns
                .clone()
                .map(|c| SheetCell {
                    address: cell_address(r, c),
                    value: values.remove(&(r, c)).unwrap_or_default(),
                    selected: r == row && c == column,
                })
                .collect(),
        })
        .collect())
}

fn sheet_chunk(sheet: &str, cell: &Cell<DataRef<'_>>) -> Option<Chunk> {
    if matches!(cell.get_value(), DataRef::Empty | DataRef::Error(_)) {
        return None;
    }
    let (row, column) = cell.get_position();
    let body: String = Data::from(cell.get_value().clone())
        .to_string()
        .trim()
        .chars()
        .take(1800)
        .collect();
    if body.is_empty() {
        return None;
    }
    Some(Chunk {
        location: format!("{sheet} · {}", cell_address(row, column)),
        body,
    })
}

fn verify_workbook(path: &Path) -> Result<(), String> {
    let file = File::open(path).map_err(|e| e.to_string())?;
    let mut archive = ZipArchive::new(file).map_err(|e| e.to_string())?;
    let mut size: u64 = 0;
    for i in 0..archive.len() {
        let part = archive.by_index_raw(i).map_err(|e| e.to_string())?;
        size = size.saturating_add(part.size());
    }
    if size > MAX_WORKBOOK_EXPANSION {
        return Err("工作簿超过 96 MB 的解压上限".into());
    }
    Ok(())
}

pub fn spreadsheet(path: &Path) -> Result<(Vec<Chunk>, bool), String> {
    verify_workbook(path)?;
    let mut workbook: Xlsx<BufReader<File>> =
        open_workbook(path).map_err(|e: calamine::XlsxError| e.to_string())?;
    let sheets = workbook.sheet_names().to_vec();
    let mut chunks = Vec::new();
    let mut partial = false;
    for sheet in sheets {
        if chunks.len() >= MAX_CELLS {
            return Ok((chunks, true));
        }
        chunks.push(Chunk {
            location: format!("工作表 · {sheet}"),
            body: sheet.clone(),
        });
        let mut reader = match workbook.worksheet_cells_reader(&sheet) {
            Ok(reader) => reader,
            Err(calamine::XlsxError::NotAWorksheet(_)) => continue,
            Err(_) => {
                partial = true;
                continue;
            }
        };
        loop {
            let cell = match reader.next_cell() {
                Ok(Some(cell)) => cell,
                Ok(None) => break,
                Err(_) => {
                    partial = true;
                    break;
                }
            };
            if let Some(chunk) = sheet_chunk(&sheet, &cell) {
                if chunks.len() >= MAX_CELLS {
                    return Ok((chunks, true));
                }
                chunks.push(chunk);
            }
        }
    }
    Ok((chunks, partial))
}

fn read_part(archive: &mut ZipArchive<File>, name: &str) -> Result<Vec<u8>, String> {
    let part = archive.by_name(name).map_err(|e| e.to_string())?;
    let mut bytes = Vec::new();
    part.take(MAX_PART_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() as u64 > MAX_PART_BYTES {
        return Err("演示文稿的 XML 部件超过解压上限".into());
    }
    Ok(bytes)
}

fn attributes(
    tag: &BytesStart<'_>,
    reader: &Reader<&[u8]>,
) -> Result<HashMap<Vec<u8>, String>, String> {
    tag.attributes()
        .map(|entry| {
            let entry = entry.map_err(|e| e.to_string())?;
            let value = entry
                .decode_and_unescape_value(reader.decoder())
                .map_err(|e| e.to_string())?;
            Ok((entry.key.as_ref().to_vec(), value.into_owned()))
        })
        .collect()
}

fn slide_order(xml: &[u8]) -> Result<Vec<String>, String> {
    let mut reader = Reader::from_reader(xml);
    let mut ids = Vec::new();
    loop {
        match reader.read_event().map_err(|e| e.to_string())? {
            Event::Start(tag) | Event::Empty(tag) if tag.local_name().as_ref() == b"sldId" => {
                let fields = attributes(&tag, &reader)?;
                if let Some((_, id)) = fields.into_iter().find(|(name, _)| name.ends_with(b":id")) {
                    ids.push(id);
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    Ok(ids)
}

fn slide_target(value: &str) -> Option<String> {
    let mut parts = if value.starts_with('/') {
        Vec::new()
    } else {
        vec!["ppt"]
    };
    for item in value.split('/') {
        match item {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            value => parts.push(value),
        }
    }
    let name = parts.join("/");
    (name.starts_with("ppt/") && name.ends_with(".xml")).then_some(name)
}

fn slide_paths(xml: &[u8]) -> Result<HashMap<String, String>, String> {
    let mut reader = Reader::from_reader(xml);
    let mut paths = HashMap::new();
    loop {
        match reader.read_event().map_err(|e| e.to_string())? {
            Event::Start(tag) | Event::Empty(tag)
                if tag.local_name().as_ref() == b"Relationship" =>
            {
                let attrs = attributes(&tag, &reader)?;
                if !attrs
                    .get(b"Type".as_slice())
                    .is_some_and(|kind| kind.ends_with("/slide"))
                    || attrs
                        .get(b"TargetMode".as_slice())
                        .is_some_and(|mode| mode == "External")
                {
                    continue;
                }
                if let (Some(id), Some(path)) = (
                    attrs.get(b"Id".as_slice()),
                    attrs
                        .get(b"Target".as_slice())
                        .and_then(|target| slide_target(target)),
                ) {
                    paths.insert(id.clone(), path);
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    Ok(paths)
}

pub fn presentation(path: &Path) -> Result<(Vec<Chunk>, bool), String> {
    let file = File::open(path).map_err(|e| e.to_string())?;
    let mut archive = ZipArchive::new(file).map_err(|e| e.to_string())?;
    let slides = slide_order(&read_part(&mut archive, "ppt/presentation.xml")?)?;
    let paths = slide_paths(&read_part(&mut archive, "ppt/_rels/presentation.xml.rels")?)?;
    let mut chunks = Vec::new();
    let mut partial = slides.len() > MAX_SLIDES;
    for (index, slide) in slides.iter().take(MAX_SLIDES).enumerate() {
        let Some(name) = paths.get(slide) else {
            partial = true;
            continue;
        };
        let text = match read_part(&mut archive, name).and_then(|xml| xml_paragraphs(&xml)) {
            Ok(text) => text,
            Err(_) => {
                partial = true;
                continue;
            }
        };
        split_lines(
            text.iter().map(String::as_str),
            |_| format!("第 {} 张幻灯片", index + 1),
            &mut chunks,
        );
        if chunks.len() > MAX_CHUNKS {
            partial = true;
            break;
        }
    }
    chunks.truncate(MAX_CHUNKS);
    Ok((chunks, partial))
}
