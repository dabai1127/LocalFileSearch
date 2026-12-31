use encoding_rs::{GB18030, UTF_16BE, UTF_16LE, WINDOWS_1252};
use jieba_rs::Jieba;
use quick_xml::{events::Event, Reader};
use std::{fs::File, io::Read, path::Path, sync::OnceLock};
use unicode_normalization::UnicodeNormalization;

const MAX_TEXT: usize = 2 * 1024 * 1024;
const MAX_DOCUMENT: u64 = 16 * 1024 * 1024;
pub(crate) const MAX_CHUNKS: usize = 800;
const MAX_PAGES: usize = 300;
const CHUNK_LENGTH: usize = 900;

pub struct Chunk {
    pub location: String,
    pub body: String,
}

pub struct Parsed {
    pub chunks: Vec<Chunk>,
    pub status: &'static str,
    pub detail: String,
}

impl Parsed {
    pub fn unavailable(status: &'static str, detail: impl Into<String>) -> Self {
        Self {
            chunks: Vec::new(),
            status,
            detail: detail.into(),
        }
    }
}

pub fn category(extension: &str) -> &'static str {
    match extension {
        "md" | "markdown" | "txt" | "rst" | "log" | "doc" | "docx" | "pdf" | "rtf" | "odt"
        | "ppt" | "pptx" => "document",
        "csv" | "tsv" | "xls" | "xlsx" | "xlsm" | "ods" => "table",
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "svg" | "heic" | "avif" | "bmp" | "ico"
        | "tiff" => "image",
        "zip" | "rar" | "7z" | "tar" | "gz" | "bz2" | "xz" => "archive",
        value if is_code(value) => "code",
        _ => "other",
    }
}

fn is_code(extension: &str) -> bool {
    matches!(
        extension,
        "py" | "js"
            | "jsx"
            | "ts"
            | "tsx"
            | "svelte"
            | "vue"
            | "html"
            | "css"
            | "scss"
            | "json"
            | "jsonl"
            | "toml"
            | "ini"
            | "xml"
            | "yaml"
            | "yml"
            | "conf"
            | "sql"
            | "sh"
            | "ps1"
            | "bat"
            | "cmd"
            | "c"
            | "h"
            | "cpp"
            | "hpp"
            | "cc"
            | "cs"
            | "rs"
            | "go"
            | "java"
            | "kt"
            | "swift"
            | "php"
            | "rb"
            | "lua"
            | "ipynb"
            | "dart"
            | "zig"
            | "cmake"
    )
}

pub fn supports_body(extension: &str, name: &str) -> bool {
    is_code(extension)
        || matches!(
            extension,
            "txt"
                | "md"
                | "markdown"
                | "rst"
                | "log"
                | "csv"
                | "tsv"
                | "pdf"
                | "docx"
                | "xlsx"
                | "pptx"
        )
        || matches!(
            name.to_ascii_lowercase().as_str(),
            "readme" | "license" | "dockerfile" | "makefile" | ".gitignore"
        )
}

pub fn normalized(value: &str) -> String {
    value.nfkc().flat_map(char::to_lowercase).collect()
}

pub(crate) fn is_han(c: char) -> bool {
    matches!(c, '\u{3400}'..='\u{4dbf}' | '\u{4e00}'..='\u{9fff}' | '\u{f900}'..='\u{faff}')
}

fn terms(value: &str) -> Vec<&str> {
    let mut words = Vec::new();
    let mut current = None;
    for (offset, character) in value.char_indices() {
        let group = character.is_alphanumeric().then(|| is_han(character));
        if let Some((start, previous)) = current {
            if group == Some(previous) {
                continue;
            }
            words.push(&value[start..offset]);
        }
        current = group.map(|group| (offset, group));
    }
    if let Some((start, _)) = current {
        words.push(&value[start..]);
    }
    words
}

fn pairs(value: &str) -> String {
    let offsets: Vec<_> = value
        .char_indices()
        .map(|(offset, _)| offset)
        .chain([value.len()])
        .collect();
    if offsets.len() < 3 {
        return value.to_owned();
    }
    offsets
        .windows(3)
        .map(|window| &value[window[0]..window[2]])
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn index_terms(value: &str) -> (String, String) {
    static JIEBA: OnceLock<Jieba> = OnceLock::new();
    let normalized = normalized(value);
    let mut tokens = Vec::new();
    let mut han = Vec::new();
    for term in terms(&normalized) {
        if term.starts_with(is_han) {
            tokens.extend(JIEBA.get_or_init(Jieba::new).cut_for_search(term, true));
            han.push(pairs(term));
        } else {
            tokens.push(term);
        }
    }
    (tokens.join(" "), han.join(" zzzgapzzz "))
}

pub fn fts_literal(value: &str) -> String {
    format!("\"{}\"", value.replace('"', "\"\""))
}

pub fn body_query(query: &str) -> (String, Vec<String>) {
    let mut found = Vec::new();
    let mut expressions = Vec::new();
    for word in terms(query).into_iter().take(16) {
        if found.iter().any(|term| term == word) {
            continue;
        }
        let literal = fts_literal(word);
        let expression = if word.starts_with(is_han) {
            let phrase = fts_literal(&pairs(word));
            format!("(tokens : {literal} OR pairs : {phrase})")
        } else if word.chars().count() > 2 {
            format!("tokens : {literal}*")
        } else {
            format!("tokens : {literal}")
        };
        found.push(word.to_owned());
        expressions.push(expression);
    }
    (expressions.join(" AND "), found)
}

fn push_chunk(chunks: &mut Vec<Chunk>, location: String, value: &str) {
    let trimmed = value.trim();
    if !trimmed.is_empty() && chunks.len() <= MAX_CHUNKS {
        chunks.push(Chunk {
            location,
            body: trimmed.to_owned(),
        });
    }
}

pub(crate) fn split_lines<'a>(
    lines: impl Iterator<Item = &'a str>,
    location: impl Fn(usize) -> String,
    chunks: &mut Vec<Chunk>,
) {
    let mut buffer = String::new();
    let mut from = 1;
    let mut length = 0;
    for (index, line) in lines.enumerate() {
        if chunks.len() > MAX_CHUNKS {
            break;
        }
        let line_length = line.chars().count();
        if length + line_length > CHUNK_LENGTH || (line.trim().is_empty() && length > 240) {
            push_chunk(chunks, location(from), &buffer);
            buffer.clear();
            length = 0;
        }
        if line_length > CHUNK_LENGTH {
            let offsets: Vec<_> = line
                .char_indices()
                .map(|(offset, _)| offset)
                .chain([line.len()])
                .collect();
            for start in (0..line_length).step_by(CHUNK_LENGTH - 100) {
                let end = (start + CHUNK_LENGTH).min(line_length);
                push_chunk(
                    chunks,
                    location(index + 1),
                    &line[offsets[start]..offsets[end]],
                );
                if end == line_length || chunks.len() > MAX_CHUNKS {
                    break;
                }
            }
            continue;
        }
        if buffer.is_empty() {
            if line.trim().is_empty() {
                continue;
            }
            from = index + 1;
        }
        buffer.push_str(line);
        buffer.push('\n');
        length += line_length + 1;
    }
    push_chunk(chunks, location(from), &buffer);
}

pub(crate) fn read_text(path: &Path) -> Result<(String, bool), String> {
    let mut bytes = Vec::new();
    File::open(path)
        .and_then(|file| file.take((MAX_TEXT + 1) as u64).read_to_end(&mut bytes))
        .map_err(|e| e.to_string())?;
    let truncated = bytes.len() > MAX_TEXT;
    bytes.truncate(MAX_TEXT);
    let decoded = if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        UTF_16LE.decode_without_bom_handling(rest).0.into_owned()
    } else if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        UTF_16BE.decode_without_bom_handling(rest).0.into_owned()
    } else if bytes.iter().take(4096).any(|byte| *byte == 0) {
        return Err("无法识别文本编码".to_owned());
    } else {
        let bytes = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(&bytes);
        match std::str::from_utf8(bytes) {
            Ok(text) => text.to_owned(),
            Err(error) if truncated && error.error_len().is_none() => {
                String::from_utf8_lossy(bytes).into_owned()
            }
            Err(_) => {
                let (text, invalid) = GB18030.decode_without_bom_handling(bytes);
                if invalid {
                    WINDOWS_1252
                        .decode_without_bom_handling(bytes)
                        .0
                        .into_owned()
                } else {
                    text.into_owned()
                }
            }
        }
    };
    Ok((decoded, truncated))
}

fn docx_text(path: &Path) -> Result<Vec<String>, String> {
    let file = File::open(path).map_err(|e| e.to_string())?;
    let mut archive = zip::ZipArchive::new(file).map_err(|e| e.to_string())?;
    let file = archive
        .by_name("word/document.xml")
        .map_err(|e| e.to_string())?;
    let mut xml = Vec::new();
    file.take(MAX_DOCUMENT + 1)
        .read_to_end(&mut xml)
        .map_err(|e| e.to_string())?;
    if xml.len() as u64 > MAX_DOCUMENT {
        return Err("Word 正文超过 16 MB 的解压上限".to_owned());
    }
    xml_paragraphs(&xml)
}

pub(crate) fn xml_paragraphs(xml: &[u8]) -> Result<Vec<String>, String> {
    let mut reader = Reader::from_reader(xml);
    let mut paragraphs = Vec::new();
    let mut line = String::new();
    let mut text = false;
    loop {
        match reader.read_event().map_err(|e| e.to_string())? {
            Event::Start(tag) if tag.local_name().as_ref() == b"t" => text = true,
            Event::End(tag) if tag.local_name().as_ref() == b"t" => text = false,
            Event::End(tag) if tag.local_name().as_ref() == b"p" => {
                paragraphs.push(std::mem::take(&mut line))
            }
            Event::Empty(tag) if matches!(tag.local_name().as_ref(), b"br" | b"tab") => {
                line.push(' ')
            }
            Event::Text(content) if text => {
                line.push_str(&content.decode().map_err(|e| e.to_string())?)
            }
            Event::GeneralRef(reference) if text => {
                let reference = reference.decode().map_err(|e| e.to_string())?;
                if let Ok(value) = quick_xml::escape::unescape(&format!("&{reference};")) {
                    line.push_str(&value);
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    Ok(paragraphs)
}

fn parse_chunks(path: &Path, extension: &str) -> Result<(Vec<Chunk>, bool), String> {
    match extension {
        "xlsx" => return crate::office::spreadsheet(path),
        "pptx" => return crate::office::presentation(path),
        _ => {}
    }
    let mut chunks = Vec::new();
    let limited = match extension {
        "docx" => {
            let paragraphs = docx_text(path)?;
            split_lines(
                paragraphs.iter().map(String::as_str),
                |line| format!("自第 {line} 段"),
                &mut chunks,
            );
            false
        }
        "pdf" => {
            let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
            let pages =
                pdf_extract::extract_text_from_mem_by_pages(&bytes).map_err(|e| e.to_string())?;
            for (index, page) in pages.iter().take(MAX_PAGES).enumerate() {
                split_lines(
                    page.lines(),
                    |_| format!("第 {} 页", index + 1),
                    &mut chunks,
                );
                if chunks.len() > MAX_CHUNKS {
                    break;
                }
            }
            pages.len() > MAX_PAGES
        }
        _ => {
            let (text, limited) = read_text(path)?;
            split_lines(text.lines(), |line| format!("自第 {line} 行"), &mut chunks);
            limited
        }
    };
    let limited = limited || chunks.len() > MAX_CHUNKS;
    chunks.truncate(MAX_CHUNKS);
    Ok((chunks, limited))
}

pub fn parse(path: &Path, extension: &str, file_size: u64) -> Parsed {
    if matches!(extension, "docx" | "pdf" | "xlsx" | "pptx") && file_size > MAX_DOCUMENT {
        return Parsed::unavailable("skipped", "文件超过 16 MB 正文索引上限");
    }
    match std::panic::catch_unwind(|| parse_chunks(path, extension)) {
        Ok(Ok((chunks, _))) if chunks.is_empty() => {
            Parsed::unavailable("empty", "未提取到可搜索的正文")
        }
        Ok(Ok((chunks, true))) => Parsed {
            chunks,
            status: "partial",
            detail: "已索引至正文大小、页数或片段上限".to_owned(),
        },
        Ok(Ok((chunks, false))) => Parsed {
            chunks,
            status: "indexed",
            detail: String::new(),
        },
        Ok(Err(error)) => Parsed::unavailable("error", format!("正文解析失败：{error}")),
        Err(_) => Parsed::unavailable("error", "正文解析失败"),
    }
}
