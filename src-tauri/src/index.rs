use crate::{ocr, parse};
use notify::{
    event::ModifyKind, Config, Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher,
};
use rusqlite::{params, Connection, OptionalExtension, Transaction};
use serde::Serialize;
use std::{
    collections::{HashMap, HashSet},
    fs::{self, Metadata},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering},
        mpsc, Arc, Mutex, Weak,
    },
    time::{Duration, Instant, UNIX_EPOCH},
};
use walkdir::WalkDir;

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;
const RECONCILE_INTERVAL: Duration = Duration::from_secs(90);

#[derive(Clone)]
pub struct Engine {
    path: PathBuf,
    sender: Arc<mpsc::Sender<Message>>,
    activity: Arc<Activity>,
}

#[derive(Default)]
pub(crate) struct Activity {
    revision: AtomicU64,
    current: Mutex<String>,
    warnings: Mutex<HashMap<i64, String>>,
    scan: Mutex<Option<(i64, usize)>>,
}

#[derive(Clone, Serialize)]
pub struct Root {
    pub id: i64,
    pub path: String,
    pub name: String,
    pub files: i64,
    pub warning: Option<String>,
    pub ocr_language: Option<String>,
    pub task_state: String,
    pub scanning: Option<usize>,
}

#[derive(Serialize)]
pub struct Status {
    pub roots: Vec<Root>,
    pub files: i64,
    pub indexed: i64,
    pub pending: i64,
    pub ocr_pending: i64,
    pub revision: u64,
    pub current: String,
}

#[derive(Serialize)]
pub struct IndexIssue {
    pub id: i64,
    pub name: String,
    pub path: String,
    pub status: String,
    pub detail: String,
    pub page: i64,
    pub total: i64,
}

#[derive(Serialize)]
pub struct IndexDetails {
    pub excluded: Vec<String>,
    pub issues: Vec<IndexIssue>,
    pub pending: i64,
    pub failed: i64,
}

enum Message {
    Sync,
    Event(notify::Result<Event>),
}

pub fn connection(path: &Path) -> Result<Connection> {
    let db = Connection::open(path)?;
    db.busy_timeout(Duration::from_secs(4))?;
    db.execute_batch("PRAGMA foreign_keys=ON; PRAGMA synchronous=NORMAL;")?;
    crate::query::register_functions(&db)?;
    db.create_scalar_function(
        "pinyin_initials",
        1,
        rusqlite::functions::FunctionFlags::SQLITE_DETERMINISTIC,
        |context| Ok(initials(&context.get::<String>(0)?)),
    )?;
    Ok(db)
}

impl Engine {
    pub fn start(path: PathBuf) -> Result<Self> {
        let mut db = connection(&path)?;
        db.execute_batch("PRAGMA journal_mode=WAL;")?;
        db.execute_batch(include_str!("schema.sql"))?;
        let version: u32 = db.pragma_query_value(None, "user_version", |row| row.get(0))?;
        if version < 3 {
            let migration = db.transaction()?;
            migration.execute_batch(include_str!("upgrade.sql"))?;
            migration.commit()?;
        }
        if version < 5 {
            let migration = db.transaction()?;
            migration.execute_batch(include_str!("upgrade5.sql"))?;
            migration.commit()?;
        }
        let (sender, receiver) = mpsc::channel();
        let sender = Arc::new(sender);
        let activity = Arc::new(Activity::default());
        let index_file = path_key(&readable_path(&path));
        let ignored = [
            format!("{index_file}-shm"),
            format!("{index_file}-wal"),
            index_file,
        ];
        let worker = Worker {
            db,
            inbox: receiver,
            activity: activity.clone(),
            ignored,
        };
        let notifications = Arc::downgrade(&sender);
        ocr::start(path.clone(), Arc::downgrade(&activity))?;
        std::thread::Builder::new()
            .name("file-index".to_owned())
            .spawn(move || worker.run(notifications))?;
        Ok(Self {
            path,
            sender,
            activity,
        })
    }

    pub fn db(&self) -> Result<Connection> {
        connection(&self.path)
    }

    pub fn add_root(&self, path: &Path) -> Result<()> {
        let path = readable_path(&fs::canonicalize(path)?);
        if !Path::new(&path).is_dir() {
            return Err("请选择一个可读取的文件夹".into());
        }
        let key = path_key(&path);
        let mut db = self.db()?;
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        for root in roots(&tx)? {
            let existing = path_key(&root.path);
            if existing == key {
                return Ok(());
            }
            if under(&key, &existing) || under(&existing, &key) {
                return Err("这个目录与已添加的目录重叠，请先移除已有的目录".into());
            }
        }
        tx.execute(
            "INSERT INTO roots(path, path_id) VALUES(?, ?)",
            params![path, key],
        )?;
        tx.commit()?;
        self.activity.changed();
        self.rescan()
    }

    pub fn remove_root(&self, id: i64) -> Result<()> {
        self.db()?.execute("DELETE FROM roots WHERE id = ?", [id])?;
        self.activity.warnings.lock().unwrap().remove(&id);
        self.activity.changed();
        self.rescan()
    }

    pub fn rescan(&self) -> Result<()> {
        self.sender
            .send(Message::Sync)
            .map_err(|_| "索引进程已停止".into())
    }

    pub fn set_task(&self, id: i64, state: &str) -> Result<()> {
        if !matches!(state, "running" | "paused" | "cancelled") {
            return Err("索引状态无效".into());
        }
        self.db()?.execute(
            "UPDATE roots SET task_state=?1,task_epoch=task_epoch+1 WHERE id=?2 AND task_state<>?1",
            params![state, id],
        )?;
        self.activity.changed();
        self.rescan()
    }

    pub fn exclude(&self, id: i64, path: &Path) -> Result<()> {
        let path = readable_path(&fs::canonicalize(path)?);
        if !Path::new(&path).is_dir() {
            return Err("请选择文件夹".into());
        }
        let key = path_key(&path);
        let mut db = self.db()?;
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let root: String = tx.query_row("SELECT path_id FROM roots WHERE id=?", [id], |row| {
            row.get(0)
        })?;
        if root == key || !under(&key, &root) {
            return Err("请选择索引目录内的子文件夹".into());
        }
        tx.execute(
            "INSERT OR IGNORE INTO exclusions(root_id,path,path_id) VALUES(?,?,?)",
            params![id, path, key],
        )?;
        tx.execute("DELETE FROM files WHERE root_id=?1 AND (path_id=?2 OR substr(path_id,1,length(?3))=?3)",params![id,key,child_prefix(&key)])?;
        tx.commit()?;
        self.activity.changed();
        self.rescan()
    }

    pub fn include(&self, id: i64, path: &str) -> Result<()> {
        self.db()?.execute(
            "DELETE FROM exclusions WHERE root_id=? AND path_id=?",
            params![id, path_key(path)],
        )?;
        self.activity.changed();
        self.rescan()
    }

    pub fn retry_file(&self, id: i64) -> Result<()> {
        let mut db = self.db()?;
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let (extension,name,enabled):(String,String,bool)=tx.query_row("SELECT f.extension,f.name,r.ocr_language IS NOT NULL FROM files f JOIN roots r ON r.id=f.root_id WHERE f.id=?",[id],|row|Ok((row.get(0)?,row.get(1)?,row.get(2)?)))?;
        tx.execute("DELETE FROM chunks WHERE file_id=?", [id])?;
        tx.execute("UPDATE files SET status=?1,detail='',ocr_status=?2,ocr_detail='',ocr_page=0,ocr_total=0,ocr_failed=0 WHERE id=?3",
            params![if parse::supports_body(&extension,&name) { "pending" } else { "name" },if enabled && ocr::supported(&extension) { "pending" } else { "off" },id])?;
        tx.execute("UPDATE roots SET task_epoch=task_epoch+1 WHERE id=(SELECT root_id FROM files WHERE id=?)",[id])?;
        tx.commit()?;
        self.activity.changed();
        Ok(())
    }

    pub fn details(&self, id: i64) -> Result<IndexDetails> {
        let db = self.db()?;
        let mut exclusions =
            db.prepare("SELECT path FROM exclusions WHERE root_id=? ORDER BY path")?;
        let excluded = exclusions
            .query_map([id], |row| row.get(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let (pending,failed)=db.query_row("SELECT count(CASE WHEN status='pending' OR ocr_status='pending' THEN 1 END),
            count(CASE WHEN status IN ('error','partial','skipped') OR ocr_status IN ('error','unavailable','partial','skipped') THEN 1 END) FROM files WHERE root_id=?",[id],|row|Ok((row.get(0)?,row.get(1)?)))?;
        let mut issue=db.prepare("SELECT id,name,path,CASE WHEN ocr_status NOT IN ('off','text','indexed','empty') THEN ocr_status ELSE status END,
            trim(detail || ' ' || ocr_detail),ocr_page,ocr_total FROM files WHERE root_id=? AND
            (status IN ('pending','error','partial','skipped') OR ocr_status IN ('pending','error','unavailable','partial','skipped'))
            ORDER BY CASE WHEN status='pending' OR ocr_status='pending' THEN 1 ELSE 0 END,ocr_page DESC,id LIMIT 150")?;
        let issues = issue
            .query_map([id], |row| {
                Ok(IndexIssue {
                    id: row.get(0)?,
                    name: row.get(1)?,
                    path: row.get(2)?,
                    status: row.get(3)?,
                    detail: row.get(4)?,
                    page: row.get(5)?,
                    total: row.get(6)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?;
        Ok(IndexDetails {
            excluded,
            issues,
            pending,
            failed,
        })
    }

    pub fn requeue_ocr(&self) -> Result<()> {
        let changed = self.db()?.execute(
            "UPDATE files SET ocr_status='pending',ocr_detail='' WHERE ocr_status='unavailable'
             AND root_id IN (SELECT id FROM roots WHERE ocr_language IS NOT NULL)",
            [],
        )?;
        if changed > 0 {
            self.activity.changed();
        }
        Ok(())
    }

    pub fn set_ocr(&self, root_id: i64, language: Option<&str>) -> Result<()> {
        let mut db = self.db()?;
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let updated = tx.execute(
            "UPDATE roots SET ocr_language=?1,ocr_epoch=ocr_epoch+1 WHERE id=?2 AND ocr_language IS NOT ?1",
            params![language, root_id],
        )?;
        if updated > 0 {
            tx.execute("DELETE FROM chunks WHERE source='ocr' AND file_id IN (SELECT id FROM files WHERE root_id=?)", [root_id])?;
            tx.execute(&format!("UPDATE files SET ocr_status=CASE WHEN ?1 AND extension IN ({}) THEN 'pending' ELSE 'off' END,
                ocr_detail='',ocr_page=0,ocr_total=0,ocr_failed=0 WHERE root_id=?2", ocr::EXTENSIONS), params![language.is_some(), root_id])?;
        }
        tx.commit()?;
        if updated > 0 {
            self.activity.changed();
        }
        Ok(())
    }

    pub fn setting(&self, key: &str) -> Result<Option<String>> {
        Ok(self
            .db()?
            .query_row("SELECT value FROM settings WHERE key=?", [key], |row| {
                row.get(0)
            })
            .optional()?)
    }

    pub fn save_setting(&self, key: &str, value: &str) -> Result<()> {
        self.db()?.execute("INSERT INTO settings(key,value) VALUES(?,?) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            params![key, value])?;
        Ok(())
    }

    pub fn status(&self) -> Result<Status> {
        let db = self.db()?;
        let warnings = self.activity.warnings.lock().unwrap().clone();
        let mut roots = roots(&db)?;
        for root in &mut roots {
            root.warning = warnings.get(&root.id).cloned();
            root.scanning = self
                .activity
                .scan
                .lock()
                .unwrap()
                .filter(|(id, _)| *id == root.id)
                .map(|(_, count)| count);
        }
        let (files, indexed, pending, ocr_pending) = db.query_row(
            "SELECT count(CASE WHEN category<>'folder' THEN 1 END), count(CASE WHEN status IN ('indexed','partial') OR ocr_status IN ('indexed','partial') THEN 1 END),
                    count(CASE WHEN status='pending' AND r.task_state='running' THEN 1 END), count(CASE WHEN ocr_status='pending' AND r.task_state='running' THEN 1 END) FROM files f JOIN roots r ON r.id=f.root_id",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )?;
        Ok(Status {
            roots,
            files,
            indexed,
            pending,
            ocr_pending,
            revision: self.activity.revision.load(Ordering::Relaxed),
            current: self.activity.current.lock().unwrap().clone(),
        })
    }
}

impl Activity {
    pub(crate) fn changed(&self) {
        self.revision.fetch_add(1, Ordering::Relaxed);
    }

    fn current(&self, value: impl Into<String>) {
        *self.current.lock().unwrap() = value.into();
    }

    fn warning(&self, id: i64, value: Option<String>) {
        let mut warnings = self.warnings.lock().unwrap();
        if let Some(value) = value {
            warnings.insert(id, value);
        } else {
            warnings.remove(&id);
        }
    }
}

fn roots(db: &Connection) -> Result<Vec<Root>> {
    let mut stmt = db.prepare(
        "SELECT r.id, r.path, (SELECT count(*) FROM files f WHERE f.root_id=r.id AND f.category<>'folder'), r.ocr_language,r.task_state FROM roots r ORDER BY r.id",
    )?;
    let rows = stmt.query_map([], |row| {
        let path: String = row.get(1)?;
        let name = Path::new(&path)
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.clone());
        Ok(Root {
            id: row.get(0)?,
            path,
            name,
            files: row.get(2)?,
            warning: None,
            ocr_language: row.get(3)?,
            task_state: row.get(4)?,
            scanning: None,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

pub fn readable_path(path: &Path) -> String {
    let value = path.to_string_lossy();
    if let Some(rest) = value.strip_prefix(r"\\?\UNC\") {
        return format!(r"\\{rest}");
    }
    value.strip_prefix(r"\\?\").unwrap_or(&value).to_owned()
}

pub(crate) fn path_key(path: &str) -> String {
    if cfg!(windows) {
        path.replace('/', "\\").to_lowercase()
    } else {
        path.to_owned()
    }
}

fn child_prefix(path: &str) -> String {
    if path.ends_with(std::path::MAIN_SEPARATOR) {
        path.to_owned()
    } else {
        format!("{path}{}", std::path::MAIN_SEPARATOR)
    }
}

fn under(path: &str, root: &str) -> bool {
    path == root || path.starts_with(&child_prefix(root))
}

fn initials(name: &str) -> String {
    use pinyin::ToPinyin;
    let mut han = false;
    let mut key = String::new();
    for letter in name.chars() {
        if let Some(reading) = letter.to_pinyin() {
            han = true;
            if let Some(first) = reading.plain().chars().next() {
                key.push(first);
            }
        } else if letter.is_ascii_alphanumeric() {
            key.push(letter.to_ascii_lowercase());
        }
    }
    if han {
        key
    } else {
        String::new()
    }
}

fn exclusions(db: &Connection, id: i64) -> Result<Vec<String>> {
    let mut statement = db.prepare_cached("SELECT path_id FROM exclusions WHERE root_id=?")?;
    let rows = statement.query_map([id], |row| row.get(0))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

pub(crate) fn is_link(metadata: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if metadata.file_attributes() & 0x400 != 0 {
            return true;
        }
    }
    metadata.file_type().is_symlink()
}

pub(crate) fn modified(metadata: &Metadata) -> i64 {
    metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |duration| {
            duration.as_nanos().min(i64::MAX as u128) as i64
        })
}

struct FileEntry {
    path: String,
    key: String,
    name: String,
    extension: String,
    modified: i64,
    size: i64,
    directory: bool,
}

impl FileEntry {
    fn new(path: &Path, metadata: &Metadata) -> Self {
        let name = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let extension = path
            .extension()
            .and_then(|value| value.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        let path = readable_path(path);
        Self {
            key: path_key(&path),
            path,
            name,
            extension,
            modified: modified(metadata),
            size: metadata.len().min(i64::MAX as u64) as i64,
            directory: metadata.is_dir(),
        }
    }
}

fn save_file(
    tx: &Transaction<'_>,
    root: i64,
    file: &FileEntry,
    ocr_enabled: bool,
) -> rusqlite::Result<bool> {
    let previous: Option<(i64, i64, i64, String, String)> = tx
        .query_row(
            "SELECT id, size, modified, path, category FROM files WHERE path_id=?",
            [&file.key],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                ))
            },
        )
        .optional()?;
    let extension = if file.directory { "" } else { &file.extension };
    let category = if file.directory {
        "folder"
    } else {
        parse::category(extension)
    };
    let stem = if file.directory || extension.is_empty() {
        &file.name
    } else {
        file.name
            .rsplit_once('.')
            .map_or(file.name.as_str(), |(stem, _)| stem)
    };
    let name_initials = initials(stem);
    let status = if !file.directory && parse::supports_body(extension, &file.name) {
        "pending"
    } else {
        "name"
    };
    let ocr_status = if ocr_enabled && ocr::supported(extension) {
        "pending"
    } else {
        "off"
    };
    if let Some((id, size, mtime, old_path, old_category)) = previous {
        if size == file.size
            && mtime == file.modified
            && old_path == file.path
            && old_category == category
        {
            return Ok(false);
        }
        tx.execute("DELETE FROM chunks WHERE file_id=?", [id])?;
        tx.execute(
            "UPDATE files SET path=?1, name=?2, name_key=?3, path_key=?4, extension=?5,
                    category=?6, size=?7, modified=?8, status=?9, detail='',ocr_status=?10,ocr_detail='',initials=?11,ocr_page=0,ocr_total=0,ocr_failed=0 WHERE id=?12",
            params![
                file.path,
                file.name,
                parse::normalized(&file.name),
                parse::normalized(&file.path),
                extension,
                category,
                file.size,
                file.modified,
                status,
                ocr_status,
                name_initials,
                id
            ],
        )?;
    } else {
        tx.execute("INSERT INTO files(root_id,path,path_id,name,name_key,path_key,extension,category,size,modified,status,ocr_status,initials)
                    VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?)",
            params![root, file.path, file.key, file.name, parse::normalized(&file.name), parse::normalized(&file.path),
                extension, category, file.size, file.modified, status, ocr_status,name_initials])?;
    }
    Ok(true)
}

struct Worker {
    db: Connection,
    inbox: mpsc::Receiver<Message>,
    activity: Arc<Activity>,
    ignored: [String; 3],
}

impl Worker {
    fn run(mut self, sender: Weak<mpsc::Sender<Message>>) {
        let mut watcher = RecommendedWatcher::new(
            move |event| {
                if let Some(sender) = sender.upgrade() {
                    let _ = sender.send(Message::Event(event));
                }
            },
            Config::default(),
        )
        .ok();
        let mut watched = HashSet::new();
        let mut refresh = true;
        let mut last_sync = Instant::now();
        let mut changes = HashMap::new();
        let mut dirty_at = Instant::now();
        loop {
            if refresh || last_sync.elapsed() >= RECONCILE_INTERVAL {
                self.sync(watcher.as_mut(), &mut watched);
                refresh = false;
                last_sync = Instant::now();
            }
            if !changes.is_empty() && dirty_at.elapsed() >= Duration::from_millis(300) {
                let paths = std::mem::take(&mut changes);
                match self.update_paths(paths) {
                    Ok(needs_scan) => refresh = needs_scan,
                    Err(_) => refresh = true,
                }
            }
            let indexing = self.index_body().unwrap_or(false);
            let wait = if indexing {
                0
            } else if changes.is_empty() {
                250
            } else {
                100
            };
            match self.inbox.recv_timeout(Duration::from_millis(wait)) {
                Ok(Message::Sync) => refresh = true,
                Ok(Message::Event(Ok(event))) => {
                    if event.need_rescan() {
                        refresh = true;
                    } else if event.kind.is_create()
                        || event.kind.is_modify()
                        || event.kind.is_remove()
                    {
                        if changes.is_empty() {
                            dirty_at = Instant::now();
                        }
                        let structural = event.kind.is_create()
                            || event.kind.is_remove()
                            || matches!(event.kind, EventKind::Modify(ModifyKind::Name(_)));
                        for path in event.paths {
                            *changes.entry(path).or_insert(false) |= structural;
                        }
                    }
                }
                Ok(Message::Event(Err(error))) => {
                    if let Some(watcher) = watcher.as_mut() {
                        for watch in watched.clone() {
                            if error.paths.is_empty()
                                || error.paths.iter().any(|path| path.starts_with(&watch))
                            {
                                let _ = watcher.unwatch(&watch);
                                watched.remove(&watch);
                            }
                        }
                    }
                    refresh = true;
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
                Err(mpsc::RecvTimeoutError::Timeout) => {}
            }
            if changes.len() > 2048 {
                changes.clear();
                refresh = true;
            }
        }
    }

    fn sync(&mut self, watcher: Option<&mut RecommendedWatcher>, watched: &mut HashSet<PathBuf>) {
        let Ok(roots) = roots(&self.db) else {
            return;
        };
        let desired: HashSet<_> = roots
            .iter()
            .filter(|root| root.task_state == "running")
            .map(|root| PathBuf::from(&root.path))
            .collect();
        if let Some(watcher) = watcher {
            for path in watched.difference(&desired) {
                let _ = watcher.unwatch(path);
            }
            watched.retain(|path| desired.contains(path) && path.is_dir());
            for path in desired.difference(watched).cloned().collect::<Vec<_>>() {
                if watcher.watch(&path, RecursiveMode::Recursive).is_ok() {
                    watched.insert(path);
                }
            }
        }
        for root in roots {
            if root.task_state != "running" {
                continue;
            }
            self.activity.current(format!("正在扫描 {}", root.name));
            *self.activity.scan.lock().unwrap() = Some((root.id, 0));
            let warning = match self.scan(&root) {
                Ok(Some(true)) => Some("部分目录无法读取".to_owned()),
                Ok(Some(false)) if !watched.contains(Path::new(&root.path)) => {
                    Some("目录监听不可用，索引会定期核对".to_owned())
                }
                Ok(_) => None,
                Err(error) => Some(format!("无法扫描：{error}")),
            };
            self.activity.warning(root.id, warning);
            *self.activity.scan.lock().unwrap() = None;
        }
        self.activity.current("");
    }

    fn scan(&mut self, root: &Root) -> Result<Option<bool>> {
        let path = Path::new(&root.path);
        let metadata = fs::symlink_metadata(path)?;
        if !metadata.is_dir() || is_link(&metadata) {
            return Err("目录已断开或位置已变更".into());
        }
        let mut old = {
            let mut query = self
                .db
                .prepare("SELECT path_id, id FROM files WHERE root_id=?")?;
            let rows = query.query_map([root.id], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
            })?;
            rows.collect::<rusqlite::Result<HashMap<_, _>>>()?
        };
        let mut blocked = Vec::new();
        let mut batch = Vec::new();
        let excluded = exclusions(&self.db, root.id)?;
        let mut scanned = 0;
        let walker = WalkDir::new(path)
            .follow_links(false)
            .into_iter()
            .filter_entry(|entry| {
                entry.depth() == 0
                    || ((!entry.file_type().is_dir()
                        || fs::symlink_metadata(entry.path())
                            .map_or(true, |metadata| !is_link(&metadata)))
                        && !excluded
                            .iter()
                            .any(|prefix| under(&path_key(&readable_path(entry.path())), prefix)))
            });
        for item in walker {
            let entry = match item {
                Ok(entry) => entry,
                Err(error) => {
                    if let Some(path) = error.path() {
                        blocked.push(path_key(&readable_path(path)));
                    }
                    continue;
                }
            };
            if !entry.file_type().is_file() && !entry.file_type().is_dir() {
                continue;
            }
            match fs::symlink_metadata(entry.path()) {
                Ok(metadata) if !is_link(&metadata) => {
                    let file = FileEntry::new(entry.path(), &metadata);
                    if self.ignored.contains(&file.key) {
                        continue;
                    }
                    old.remove(&file.key);
                    batch.push(file);
                    scanned += 1;
                }
                Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                    blocked.push(path_key(&readable_path(entry.path())))
                }
                _ => {}
            }
            if batch.len() >= 96 {
                if !self.save_batch(root.id, &batch)? {
                    return Ok(None);
                }
                *self.activity.scan.lock().unwrap() = Some((root.id, scanned));
                batch.clear();
            }
        }
        if !self.save_batch(root.id, &batch)? {
            return Ok(None);
        }
        let removed: Vec<_> = old
            .into_iter()
            .filter(|(path, _)| !blocked.iter().any(|prefix| under(path, prefix)))
            .map(|(_, id)| id)
            .collect();
        for page in removed.chunks(96) {
            let tx = self
                .db
                .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            if !tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM roots WHERE id=? AND task_state='running')",
                [root.id],
                |row| row.get::<_, bool>(0),
            )? {
                return Ok(None);
            }
            for id in page {
                tx.execute("DELETE FROM files WHERE id=?", [id])?;
            }
            tx.commit()?;
            self.activity.changed();
        }
        Ok(Some(!blocked.is_empty()))
    }

    fn save_batch(&mut self, root: i64, batch: &[FileEntry]) -> Result<bool> {
        let tx = self
            .db
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let ocr_enabled = tx
            .query_row(
                "SELECT ocr_language IS NOT NULL FROM roots WHERE id=? AND task_state='running'",
                [root],
                |row| row.get(0),
            )
            .optional()?;
        let Some(ocr_enabled) = ocr_enabled else {
            return Ok(false);
        };
        let excluded = exclusions(&tx, root)?;
        let mut changed = false;
        for file in batch {
            if !excluded.iter().any(|prefix| under(&file.key, prefix)) {
                changed |= save_file(&tx, root, file, ocr_enabled)?;
            }
        }
        tx.commit()?;
        if changed {
            self.activity.changed();
        }
        Ok(true)
    }

    fn update_paths(&mut self, paths: HashMap<PathBuf, bool>) -> Result<bool> {
        let roots = roots(&self.db)?;
        let mut refresh = false;
        for (path, structural) in paths {
            let key = path_key(&readable_path(&path));
            if self.ignored.contains(&key) {
                continue;
            }
            let Some(root) = roots.iter().find(|root| under(&key, &path_key(&root.path))) else {
                continue;
            };
            let root_path = Path::new(&root.path);
            if root.task_state != "running"
                || key == path_key(&root.path)
                || !root_path.is_dir()
                || exclusions(&self.db, root.id)?
                    .iter()
                    .any(|prefix| under(&key, prefix))
            {
                continue;
            }
            match fs::symlink_metadata(&path) {
                Ok(metadata) if metadata.is_file() && !is_link(&metadata) => {
                    // A watcher may report a child of a junction before reconciliation skips it.
                    let canonical = fs::canonicalize(&path).map(|path| path_key(&readable_path(&path)));
                    if canonical.is_ok_and(|canonical| canonical == key) {
                        self.save_batch(root.id, &[FileEntry::new(&path, &metadata)])?;
                    }
                }
                Ok(metadata) if metadata.is_dir() && !is_link(&metadata) => {
                    // Directory creation and rename can introduce files without child events.
                    if structural { refresh = true; }
                }
                Ok(_) => {
                    if self.db.execute("DELETE FROM files WHERE root_id=?1 AND (path_id=?2 OR substr(path_id,1,length(?3))=?3)",
                        params![root.id, key, child_prefix(&key)])? > 0 { self.activity.changed(); }
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    if self.db.execute("DELETE FROM files WHERE root_id=?1 AND (path_id=?2 OR substr(path_id,1,length(?3))=?3)",
                        params![root.id, key, child_prefix(&key)])? > 0 { self.activity.changed(); }
                }
                Err(_) => {}
            }
        }
        Ok(refresh)
    }

    fn index_body(&mut self) -> Result<bool> {
        let next: Option<(i64, String, String, i64, i64,i64)> = self.db.query_row(
            "SELECT f.id,f.path,f.extension,f.size,f.modified,r.task_epoch FROM files f JOIN roots r ON r.id=f.root_id WHERE f.status='pending' AND r.task_state='running' ORDER BY f.id LIMIT 1", [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?,row.get(5)?)),
        ).optional()?;
        let Some((id, path, extension, size, mtime, epoch)) = next else {
            return Ok(false);
        };
        let source = Path::new(&path);
        let trusted = fs::canonicalize(source)
            .ok()
            .is_some_and(|resolved| path_key(&readable_path(&resolved)) == path_key(&path));
        let parsed = if trusted {
            parse::parse(source, &extension, size as u64)
        } else {
            parse::Parsed::unavailable("error", "文件已移动或暂时无法读取")
        };
        let records = tokenize_chunks(parsed.chunks);
        let tx = self.db.transaction()?;
        let changed = tx.execute("UPDATE files SET status=?1,detail=?2 WHERE id=?3 AND size=?4 AND modified=?5 AND status='pending'
            AND EXISTS(SELECT 1 FROM roots r WHERE r.id=files.root_id AND r.task_epoch=?6 AND r.task_state='running')",
            params![parsed.status, parsed.detail, id, size, mtime,epoch])?;
        if changed > 0 {
            insert_chunks(&tx, id, "text", records)?;
        }
        tx.commit()?;
        if changed > 0 {
            self.activity.changed();
        }
        Ok(true)
    }
}

pub(crate) fn tokenize_chunks(chunks: Vec<parse::Chunk>) -> Vec<(parse::Chunk, String, String)> {
    chunks
        .into_iter()
        .map(|chunk| {
            let (tokens, pairs) = parse::index_terms(&chunk.body);
            (chunk, tokens, pairs)
        })
        .collect()
}

pub(crate) fn insert_chunks(
    tx: &Transaction<'_>,
    file_id: i64,
    source: &str,
    records: Vec<(parse::Chunk, String, String)>,
) -> Result<()> {
    let mut add_chunk =
        tx.prepare_cached("INSERT INTO chunks(file_id,location,body,source) VALUES(?,?,?,?)")?;
    let mut add_fts =
        tx.prepare_cached("INSERT INTO body_fts(rowid,tokens,pairs) VALUES(?,?,?)")?;
    for (chunk, tokens, pairs) in records {
        add_chunk.execute(params![file_id, chunk.location, chunk.body, source])?;
        add_fts.execute(params![tx.last_insert_rowid(), tokens, pairs])?;
    }
    Ok(())
}
