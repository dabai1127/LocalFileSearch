use crate::{index::Result, parse};
use rusqlite::{functions::FunctionFlags, named_params, Connection, OptionalExtension, Row};
use serde::{Deserialize, Serialize};

const PAGE_SIZE: usize = 100;
const FILE_FIELDS: &str =
    "f.id,f.root_id,f.path,f.name,f.extension,f.category,f.size,f.modified,f.status,f.detail,f.ocr_status,f.ocr_detail";

#[derive(Deserialize)]
pub struct SearchRequest {
    pub query: String,
    pub root_id: Option<i64>,
    pub category: Option<String>,
    pub mode: String,
    pub page: usize,
    #[serde(default)]
    pub extensions: Vec<String>,
    pub modified_from: Option<i64>,
    pub modified_until: Option<i64>,
    #[serde(default)]
    pub sort: String,
}

#[derive(Serialize)]
pub struct SearchPage {
    pub hits: Vec<Hit>,
    pub has_more: bool,
}

#[derive(Serialize)]
pub struct Hit {
    pub id: i64,
    pub root_id: i64,
    pub path: String,
    pub name: String,
    pub extension: String,
    pub category: String,
    pub size: i64,
    pub modified: i64,
    pub status: String,
    pub detail: String,
    pub ocr_status: String,
    pub ocr_detail: String,
    pub matched: String,
    pub snippet: String,
    pub location: String,
    pub chunk_id: Option<i64>,
}

#[derive(Serialize)]
pub struct Preview {
    pub location: String,
    pub body: String,
    pub from_match: bool,
    pub source: String,
}

#[derive(Serialize)]
pub struct Match {
    pub id: i64,
    pub location: String,
    pub body: String,
    pub source: String,
    pub line_offset: usize,
}

pub fn matches(db: &Connection, id: i64, query: &str, offset: usize) -> Result<Vec<Match>> {
    let (value, phrases) = search_text(query);
    let (expression, terms) = parse::body_query(&value);
    if expression.is_empty() && phrases.is_empty() {
        return Ok(Vec::new());
    }
    let limit = 40;
    let mut skip = offset.min(30_000);
    let (sql, expression) = if expression.is_empty() {
        ("SELECT c.id,c.location,c.body,c.source FROM chunks c WHERE c.file_id=:id AND :expression=''
          AND contains_phrases(c.body,:phrases) ORDER BY c.id", String::new())
    } else {
        ("SELECT c.id,c.location,c.body,c.source FROM body_fts JOIN chunks c ON c.id=body_fts.rowid
          WHERE c.file_id=:id AND body_fts MATCH :expression AND (:phrases='' OR contains_phrases(c.body,:phrases))
          ORDER BY CASE WHEN c.source='text' THEN 0 ELSE 1 END,bm25(body_fts,2.0,1.0),c.id",expression)
    };
    let mut statement = db.prepare(sql)?;
    let rows = statement.query_map(
        named_params! {":id":id,":expression":expression,":phrases":phrases},
        |row| {
            Ok(Match {
                id: row.get(0)?,
                location: row.get(1)?,
                body: row.get(2)?,
                source: row.get(3)?,
                line_offset: 0,
            })
        },
    )?;
    let required = if phrases.is_empty() {
        terms
    } else {
        phrases.split('\u{1f}').map(str::to_owned).collect()
    };
    let mut output = Vec::new();
    for row in rows {
        let row = row?;
        let lines: Vec<_> = row
            .body
            .lines()
            .enumerate()
            .filter(|(_, line)| {
                let line = normalized_phrase(line);
                required.iter().all(|term| line.contains(term))
            })
            .collect();
        if lines.len() < 2 {
            if skip > 0 {
                skip -= 1;
                continue;
            }
            let line_offset = lines.first().map_or(0, |(number, _)| *number);
            output.push(Match { line_offset, ..row });
        } else {
            for (line_offset, line) in lines {
                if skip > 0 {
                    skip -= 1;
                    continue;
                }
                output.push(Match {
                    id: row.id,
                    location: row.location.clone(),
                    body: line.to_owned(),
                    source: row.source.clone(),
                    line_offset,
                });
                if output.len() == limit {
                    break;
                }
            }
        }
        if output.len() == limit {
            break;
        }
    }
    Ok(output)
}

const FILTER: &str = "(:root IS NULL OR f.root_id=:root) AND (:category IS NULL OR f.category=:category)
    AND (:extensions='' OR instr(:extensions, ',' || f.extension || ',')>0)
    AND (:modified_from IS NULL OR f.modified>=:modified_from) AND (:modified_until IS NULL OR f.modified<:modified_until)";

fn normalized_phrase(value: &str) -> String {
    parse::normalized(value)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

pub(crate) fn register_functions(db: &Connection) -> rusqlite::Result<()> {
    db.create_scalar_function(
        "contains_phrases",
        2,
        FunctionFlags::SQLITE_DETERMINISTIC,
        |ctx| {
            let phrases = ctx.get::<String>(1)?;
            if phrases.is_empty() {
                return Ok(true);
            }
            let text = normalized_phrase(&ctx.get::<String>(0)?);
            Ok(phrases.split('\u{1f}').all(|phrase| text.contains(phrase)))
        },
    )
}

fn search_text(query: &str) -> (String, String) {
    let raw = parse::normalized(
        &query
            .trim()
            .chars()
            .filter(|character| *character != '\u{1f}')
            .take(160)
            .collect::<String>(),
    );
    let mut plain = String::new();
    let mut phrases = Vec::new();
    let mut opening = None;
    let mut content = String::new();
    for character in raw.chars() {
        match opening {
            Some(close) if character == close => {
                let phrase = normalized_phrase(&content);
                if !phrase.is_empty() {
                    phrases.push(phrase);
                }
                plain.push_str(&content);
                content.clear();
                opening = None;
            }
            Some(_) => content.push(character),
            None if character == '"' || character == '“' || character == '「' => {
                opening = Some(if character == '“' {
                    '”'
                } else if character == '「' {
                    '」'
                } else {
                    '"'
                });
            }
            None => plain.push(character),
        }
    }
    if opening.is_some() {
        plain.push_str(&content);
    }
    (normalized_phrase(&plain), phrases.join("\u{1f}"))
}

fn hit_from_row(row: &Row<'_>, terms: &[String]) -> rusqlite::Result<Hit> {
    let modified: i64 = row.get(7)?;
    let rank: i64 = row.get(12)?;
    let body: String = row.get(13)?;
    let matched = match rank {
        0..=2 => "name",
        3 => "body",
        4 => "path",
        5 => "pinyin",
        _ => "",
    };
    Ok(Hit {
        id: row.get(0)?,
        root_id: row.get(1)?,
        path: row.get(2)?,
        name: row.get(3)?,
        extension: row.get(4)?,
        category: row.get(5)?,
        size: row.get(6)?,
        modified: modified / 1_000_000,
        status: row.get(8)?,
        detail: row.get(9)?,
        ocr_status: row.get(10)?,
        ocr_detail: row.get(11)?,
        matched: matched.to_owned(),
        snippet: snippet(&body, terms),
        location: row.get(14)?,
        chunk_id: row.get(15)?,
    })
}

fn snippet(body: &str, terms: &[String]) -> String {
    let text = body.split_whitespace().collect::<Vec<_>>().join(" ");
    let normalized = parse::normalized(&text);
    let hit = terms
        .iter()
        .filter_map(|term| normalized.find(term))
        .min()
        .unwrap_or(0);
    let start = normalized[..hit].chars().count().saturating_sub(36);
    let value: String = text.chars().skip(start).take(178).collect();
    let before = if start > 0 { "…" } else { "" };
    let after = if text.chars().count() > start + 178 {
        "…"
    } else {
        ""
    };
    format!("{before}{value}{after}")
}

pub fn search(db: &Connection, request: &SearchRequest) -> Result<SearchPage> {
    let (value, phrases) = search_text(&request.query);
    let mut extensions = request
        .extensions
        .iter()
        .take(18)
        .map(|value| value.trim().trim_start_matches('.').to_ascii_lowercase())
        .filter(|value| {
            !value.is_empty()
                && value.len() <= 20
                && value
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
        })
        .collect::<Vec<_>>()
        .join(",");
    if !extensions.is_empty() {
        extensions = format!(",{extensions},");
    }
    let modified_from = request
        .modified_from
        .map(|time| time.saturating_mul(1_000_000));
    let modified_until = request
        .modified_until
        .map(|time| time.saturating_mul(1_000_000));
    let requested_order = match request.sort.as_str() {
        "newest" => Some("f.modified DESC,f.id DESC"),
        "oldest" => Some("f.modified ASC,f.id ASC"),
        "name" => Some("f.name_key ASC,f.id ASC"),
        _ => None,
    };
    let offset = request.page.saturating_mul(PAGE_SIZE).min(1_000_000);
    let limit = PAGE_SIZE + 1;
    let mut hits = if value.is_empty() {
        let order = requested_order.unwrap_or("f.modified DESC,f.id DESC");
        let mut statement = db.prepare(&format!(
            "SELECT {FILE_FIELDS}, 6, '', '', NULL FROM files f
            WHERE {FILTER} AND (:category='folder' OR f.category<>'folder') ORDER BY {order} LIMIT :limit OFFSET :offset"
        ))?;
        let rows = statement.query_map(named_params! {
            ":root":request.root_id, ":category":request.category, ":limit":limit, ":offset":offset,
            ":extensions":extensions, ":modified_from":modified_from, ":modified_until":modified_until,
        }, |row| hit_from_row(row, &[]))?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    } else {
        let name = if cfg!(windows) {
            value.replace('/', "\\")
        } else {
            value.clone()
        };
        let (body, mut terms) = parse::body_query(&value);
        if !phrases.is_empty() {
            terms.extend(phrases.split('\u{1f}').map(str::to_owned));
        }
        let name_source = if name.chars().count() >= 3 {
            "SELECT rowid AS id FROM names_fts WHERE names_fts MATCH :name_fts"
        } else {
            "SELECT id FROM files WHERE :name_fts IS NOT NULL"
        };
        let initials = if phrases.is_empty()
            && name.len() >= 2
            && name
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
        {
            name.as_str()
        } else {
            ""
        };
        let body_source = if body.is_empty() && !phrases.is_empty() {
            "SELECT c.file_id,c.id,0.0 AS score FROM chunks c JOIN files f ON f.id=c.file_id
             WHERE :body_enabled AND :body IS NOT NULL"
        } else {
            "SELECT c.file_id,c.id,bm25(body_fts,2.0,1.0) AS score
             FROM body_fts JOIN chunks c ON c.id=body_fts.rowid JOIN files f ON f.id=c.file_id
             WHERE :body_enabled AND body_fts MATCH :body"
        };
        let order = requested_order.unwrap_or("m.priority,m.score,f.modified DESC,f.id DESC");
        let sql = format!(
            "WITH name_hits AS (
                SELECT f.id AS file_id, CASE
                    WHEN f.name_key=:name OR (f.extension<>'' AND f.name_key=:name || '.' || f.extension) THEN 0
                    WHEN substr(f.name_key,1,length(:name))=:name THEN 1
                    WHEN instr(f.name_key,:name)>0 THEN 2 ELSE 4 END AS priority
                FROM ({name_source}) n JOIN files f ON f.id=n.id
                WHERE :name_enabled AND {FILTER} AND instr(f.path_key,:name)>0
             ), body_hits AS MATERIALIZED (
                {body_source} AND {FILTER} AND (:phrases='' OR contains_phrases(c.body,:phrases))
             ), best_body AS (
                SELECT file_id,id,score,ROW_NUMBER() OVER(PARTITION BY file_id ORDER BY score,id) AS ordinal
                FROM body_hits
             ), merged AS (
                SELECT file_id,priority,NULL AS chunk_id,0.0 AS score FROM name_hits
                UNION ALL
                SELECT file_id,3,id,score FROM best_body WHERE ordinal=1
                UNION ALL
                SELECT f.id,5,NULL,0.0 FROM files f WHERE :name_enabled AND :initials<>'' AND f.initials<>''
                    AND f.initials>=:initials AND f.initials < :initials || '{{' AND {FILTER}
             ), per_file AS (
                SELECT file_id,min(priority) AS priority,max(chunk_id) AS chunk_id,min(score) AS score
                FROM merged GROUP BY file_id
             ) SELECT {FILE_FIELDS},m.priority,coalesce(c.body,''),coalesce(c.location,''),m.chunk_id
                FROM per_file m JOIN files f ON f.id=m.file_id LEFT JOIN chunks c ON c.id=m.chunk_id
                ORDER BY {order} LIMIT :limit OFFSET :offset"
        );
        let mut statement = db.prepare(&sql)?;
        let body_enabled = request.mode != "name" && (!body.is_empty() || !phrases.is_empty());
        let rows = statement.query_map(named_params! {
            ":name": name, ":name_fts": parse::fts_literal(&name), ":name_enabled": request.mode != "body",
            ":initials":initials,
            ":body": if body_enabled { body.as_str() } else { "\"zzznoqueryzzz\"" }, ":body_enabled": body_enabled,
            ":phrases":phrases, ":extensions":extensions, ":modified_from":modified_from, ":modified_until":modified_until,
            ":root":request.root_id, ":category":request.category, ":limit":limit, ":offset":offset,
        }, |row| hit_from_row(row, &terms))?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    let has_more = hits.len() > PAGE_SIZE;
    hits.truncate(PAGE_SIZE);
    Ok(SearchPage { hits, has_more })
}

pub fn preview(db: &Connection, file_id: i64, chunk_id: Option<i64>) -> Result<Option<Preview>> {
    if let Some(chunk_id) = chunk_id {
        let hit = db
            .query_row(
                "SELECT location,body,source FROM chunks WHERE id=?1 AND file_id=?2",
                [chunk_id, file_id],
                |row| {
                    Ok(Preview {
                        location: row.get(0)?,
                        body: row.get(1)?,
                        from_match: true,
                        source: row.get(2)?,
                    })
                },
            )
            .optional()?;
        if hit.is_some() {
            return Ok(hit);
        }
    }
    Ok(db
        .query_row(
            "SELECT location,body,source FROM chunks WHERE file_id=? ORDER BY id LIMIT 1",
            [file_id],
            |row| {
                Ok(Preview {
                    location: row.get(0)?,
                    body: row.get(1)?,
                    from_match: false,
                    source: row.get(2)?,
                })
            },
        )
        .optional()?)
}

pub fn source_path(db: &Connection, file_id: i64) -> Result<String> {
    db.query_row("SELECT path FROM files WHERE id=?", [file_id], |row| {
        row.get(0)
    })
    .optional()?
    .ok_or_else(|| "索引中已找不到该文件".into())
}
