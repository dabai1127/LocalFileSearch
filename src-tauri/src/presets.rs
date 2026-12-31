use crate::index::{Engine, Result};
use rusqlite::params;
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
pub struct Filters {
    pub scope: Option<i64>,
    pub category: Option<String>,
    pub mode: String,
    pub extensions: String,
    pub from: String,
    pub to: String,
    pub sort: String,
    pub days: Option<u32>,
}

#[derive(Serialize)]
pub struct Preset {
    pub id: i64,
    pub name: String,
    pub filters: Filters,
}

pub fn list(engine: &Engine) -> Result<Vec<Preset>> {
    let db = engine.db()?;
    let mut query = db.prepare("SELECT id,name,config FROM presets ORDER BY id")?;
    let rows = query.query_map([], |row| {
        Ok((
            row.get::<_, i64>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
        ))
    })?;
    rows.map(|item| {
        let (id, name, config) = item?;
        Ok(Preset {
            id,
            name,
            filters: serde_json::from_str(&config)?,
        })
    })
    .collect()
}

pub fn save(engine: &Engine, name: &str, filters: Filters) -> Result<()> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 48 {
        return Err("名称须为 1–48 个字符".into());
    }
    let mut db = engine.db()?;
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    if tx.query_row("SELECT count(*) FROM presets", [], |row| {
        row.get::<_, i64>(0)
    })? >= 50
    {
        return Err("最多可以保存 50 个筛选".into());
    }
    tx.execute(
        "INSERT INTO presets(name,config) VALUES(?,?)",
        params![name, serde_json::to_string(&filters)?],
    )?;
    tx.commit()?;
    Ok(())
}
