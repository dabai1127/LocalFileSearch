use crate::{
    index::{self, Activity, Result},
    parse, vision,
};
use rusqlite::{params, Connection, OptionalExtension};
use std::{
    path::{Path, PathBuf},
    sync::Weak,
    time::Duration,
};

pub const EXTENSIONS: &str = "'pdf','png','jpg','jpeg','bmp','tif','tiff','webp','gif'";
const MAX_BYTES: i64 = 32 * 1024 * 1024;
const MAX_PAGES: u32 = 300;

pub fn supported(ext: &str) -> bool {
    matches!(
        ext,
        "pdf" | "png" | "jpg" | "jpeg" | "bmp" | "tif" | "tiff" | "webp" | "gif"
    )
}
pub use vision::{languages, Language};

struct Job {
    id: i64,
    path: String,
    extension: String,
    size: i64,
    modified: i64,
    language: String,
    epoch: i64,
    task_epoch: i64,
    page: u32,
    total: u32,
    failed: u32,
}

pub(crate) fn start(path: PathBuf, activity: Weak<Activity>) -> Result<()> {
    let mut db = index::connection(&path)?;
    std::thread::Builder::new()
        .name("offline-ocr".into())
        .spawn(move || {
            while activity.strong_count() > 0 {
                match process_next(&mut db) {
                    Ok(true) => {
                        if let Some(activity) = activity.upgrade() {
                            activity.changed();
                        }
                    }
                    _ => std::thread::sleep(Duration::from_millis(280)),
                }
            }
        })?;
    Ok(())
}

fn next(db: &Connection) -> Result<Option<Job>> {
    Ok(db.query_row("SELECT f.id,f.path,f.extension,f.size,f.modified,r.ocr_language,r.ocr_epoch,r.task_epoch,f.ocr_page,f.ocr_total,f.ocr_failed
        FROM files f JOIN roots r ON r.id=f.root_id WHERE f.ocr_status='pending' AND r.ocr_language IS NOT NULL
        AND r.task_state='running' AND f.status<>'pending' ORDER BY f.id LIMIT 1",[],|row|Ok(Job {
            id:row.get(0)?,path:row.get(1)?,extension:row.get(2)?,size:row.get(3)?,modified:row.get(4)?,language:row.get(5)?,epoch:row.get(6)?,
            task_epoch:row.get(7)?,page:row.get(8)?,total:row.get(9)?,failed:row.get(10)?,
        })).optional()?)
}

fn clean_text(value: &str) -> String {
    value
        .lines()
        .map(|line| {
            let mut text = String::new();
            let mut space = false;
            let mut previous_han = false;
            for character in line.trim().chars() {
                if character.is_whitespace() {
                    space = true;
                    continue;
                }
                let han = parse::is_han(character);
                if space && !(previous_han && han) {
                    text.push(' ');
                }
                text.push(character);
                space = false;
                previous_han = han;
            }
            text
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn unchanged(job: &Job) -> bool {
    let path = Path::new(&job.path);
    path.canonicalize().is_ok_and(|resolved| {
        index::path_key(&index::readable_path(&resolved)) == index::path_key(&job.path)
    }) && std::fs::symlink_metadata(path).is_ok_and(|meta| {
        meta.is_file()
            && !index::is_link(&meta)
            && index::modified(&meta) == job.modified
            && meta.len() == job.size as u64
    })
}

fn process_next(db: &mut Connection) -> Result<bool> {
    let Some(job) = next(db)? else {
        return Ok(false);
    };
    let pdf = job.extension == "pdf";
    let mut page = job.page + 1;
    let mut total = job.total;
    let mut failed = job.failed;
    let mut chunks = Vec::new();
    let mut detail = String::new();
    let mut status = "pending";
    if job.size > MAX_BYTES {
        status = "skipped";
        detail = "文件超过 32 MB 图文识别上限".into();
    } else if !unchanged(&job) {
        status = "error";
        detail = "文件状态已变化，等待目录校对".into();
    } else {
        if pdf && total == 0 {
            match vision::page_count(Path::new(&job.path)) {
                Ok(count) if count > 0 => total = count,
                Ok(_) => {
                    status = "error";
                    detail = "PDF 没有可识别的页面".into();
                }
                Err(error) => {
                    status = "error";
                    detail = error.to_string();
                }
            }
        }
        let location = format!("第 {page} 页");
        let has_text=pdf && total>0 && db.query_row("SELECT EXISTS(SELECT 1 FROM chunks WHERE file_id=? AND source='text' AND location=? AND length(body)>=30)",
            params![job.id,location],|row|row.get::<_,bool>(0))?;
        if status == "pending" && !has_text {
            match vision::page(Path::new(&job.path), page, Some(&job.language)) {
                Ok(result) => {
                    total = result.total;
                    let label = if pdf {
                        format!("第 {page} 页 · OCR")
                    } else {
                        "图中文字 · OCR".into()
                    };
                    let value = clean_text(&result.text);
                    parse::split_lines(value.lines(), |_| label.clone(), &mut chunks);
                    let saved: usize = db.query_row(
                        "SELECT count(*) FROM chunks WHERE file_id=? AND source='ocr'",
                        [job.id],
                        |row| row.get(0),
                    )?;
                    let remaining = parse::MAX_CHUNKS.saturating_sub(saved);
                    if chunks.len() > remaining {
                        chunks.truncate(remaining);
                        status = "partial";
                        detail = format!("已达到每份文件的 OCR 片段上限，处理至第 {page} 页");
                    }
                }
                Err(error) => {
                    let message = error.to_string();
                    detail = format!("第 {page} 页 · {message}");
                    if message.contains("OCR 语言") {
                        status = "unavailable";
                        page = job.page;
                    } else {
                        failed += 1;
                        if total == 0 {
                            status = "error";
                            page = job.page;
                        }
                    }
                }
            }
        }
        if status == "pending" && page >= total.min(MAX_PAGES) {
            let has_chunks = !chunks.is_empty()
                || db.query_row(
                    "SELECT EXISTS(SELECT 1 FROM chunks WHERE file_id=? AND source='ocr')",
                    [job.id],
                    |row| row.get::<_, bool>(0),
                )?;
            if failed > 0 || total > MAX_PAGES {
                status = if has_chunks { "partial" } else { "error" };
                if detail.is_empty() {
                    detail = format!("已处理 {page} 页 · {failed} 页识别失败");
                }
            } else if has_chunks {
                status = "indexed";
            } else if pdf
                && db.query_row(
                    "SELECT EXISTS(SELECT 1 FROM chunks WHERE file_id=? AND source='text')",
                    [job.id],
                    |row| row.get::<_, bool>(0),
                )?
            {
                status = "text";
            } else {
                status = "empty";
                detail = "OCR 未识别到文字".into();
            }
        }
    }
    let records = if unchanged(&job) {
        index::tokenize_chunks(chunks)
    } else {
        Vec::new()
    };
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let changed=tx.execute("UPDATE files SET ocr_status=?1,ocr_detail=?2,ocr_page=?3,ocr_total=?4,ocr_failed=?5
        WHERE id=?6 AND size=?7 AND modified=?8 AND ocr_page=?9 AND ocr_status='pending'
        AND EXISTS(SELECT 1 FROM roots r WHERE r.id=files.root_id AND r.ocr_epoch=?10 AND r.task_epoch=?11 AND r.task_state='running')",
        params![status,detail,page,total,failed,job.id,job.size,job.modified,job.page,job.epoch,job.task_epoch])?;
    if changed > 0 {
        index::insert_chunks(&tx, job.id, "ocr", records)?;
    }
    tx.commit()?;
    Ok(changed > 0)
}
