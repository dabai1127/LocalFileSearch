use crate::{
    index::{self, Result},
    parse, query, vision,
};
use rusqlite::Connection;
use serde::Serialize;
use std::path::{Path, PathBuf};

#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Context {
    Image {
        image: String,
        page: u32,
        total: u32,
    },
    Text {
        first: usize,
        line: usize,
        lines: Vec<String>,
    },
    Sheet {
        sheet: String,
        row: u32,
        column: u32,
        rows: Vec<crate::office::SheetRow>,
    },
}

fn page_number(location: &str) -> Option<u32> {
    location.split_whitespace().nth(1)?.parse().ok()
}

pub fn checked_path(db: &Connection, id: i64) -> Result<(PathBuf, String)> {
    let raw = query::source_path(db, id)?;
    let path = PathBuf::from(&raw);
    let resolved = path
        .canonicalize()
        .map_err(|_| "文件已移动或无法访问，请刷新索引")?;
    if index::path_key(&index::readable_path(&resolved)) != index::path_key(&raw) {
        return Err("文件位置已发生变化，请刷新索引".into());
    }
    let kind = db.query_row("SELECT category FROM files WHERE id=?", [id], |row| {
        row.get(0)
    })?;
    let metadata = std::fs::symlink_metadata(&path)?;
    if index::is_link(&metadata)
        || (kind == "folder" && !metadata.is_dir())
        || (kind != "folder" && !metadata.is_file())
    {
        return Err("文件类型已变化，请刷新索引".into());
    }
    Ok((path, kind))
}

pub fn context(
    db: &Connection,
    id: i64,
    chunk: Option<i64>,
    number: Option<u32>,
    line_offset: Option<usize>,
) -> Result<Option<Context>> {
    let (path, category) = checked_path(db, id)?;
    if category == "folder" {
        return Ok(None);
    }
    let extension = path
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let preview = query::preview(db, id, chunk)?;
    let location = preview
        .as_ref()
        .map(|value| value.location.as_str())
        .unwrap_or_default();
    if extension == "pdf" || (category == "image" && crate::ocr::supported(&extension)) {
        if std::fs::metadata(&path)?.len() > 64 * 1024 * 1024 {
            return Err("文件超过 64 MB 预览上限".into());
        }
        let number = number.or_else(|| page_number(location)).unwrap_or(1);
        let page = vision::page(&path, number, None)?;
        return Ok(page.image.map(|image| Context::Image {
            image,
            page: number,
            total: page.total,
        }));
    }
    if extension == "xlsx" {
        if let Some((sheet, cell)) = location
            .rsplit_once(" · ")
            .filter(|(sheet, _)| *sheet != "工作表")
        {
            if let Some((row, column)) = crate::office::cell_position(cell) {
                let rows = crate::office::sheet_context(&path, sheet, row, column)?;
                return Ok(Some(Context::Sheet {
                    sheet: sheet.to_owned(),
                    row,
                    column,
                    rows,
                }));
            }
        }
        return Ok(None);
    }
    let filename = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default();
    if parse::supports_body(&extension, filename)
        && !matches!(extension.as_str(), "docx" | "pptx")
        && location.starts_with("自第 ")
    {
        return text_context(
            &path,
            usize::try_from(page_number(location).unwrap_or(1))
                .unwrap_or(1)
                .saturating_add(line_offset.unwrap_or(0).min(900)),
        )
        .map(Some);
    }
    Ok(None)
}

fn text_context(path: &Path, line: usize) -> Result<Context> {
    let (value, _) = parse::read_text(path)?;
    let first = line.saturating_sub(6).max(1);
    let lines = value
        .lines()
        .skip(first - 1)
        .take(15)
        .map(|line| line.chars().take(2200).collect())
        .collect();
    Ok(Context::Text { first, line, lines })
}
