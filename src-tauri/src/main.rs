#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod desktop;
mod index;
mod ocr;
mod office;
mod parse;
mod presets;
mod query;
mod source;
#[cfg(test)]
mod tests;
mod vision;

use index::Engine;
use tauri::{AppHandle, Manager, State};
use tauri_plugin_clipboard_manager::ClipboardExt;
use tauri_plugin_dialog::DialogExt;
use tauri_plugin_opener::OpenerExt;

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> index::Result<T> + Send + 'static,
) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(work)
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error| error.to_string())
}

#[tauri::command]
async fn status(engine: State<'_, Engine>) -> Result<index::Status, String> {
    let engine = engine.inner().clone();
    blocking(move || engine.status()).await
}

#[tauri::command]
async fn add_folder(app: AppHandle, engine: State<'_, Engine>) -> Result<bool, String> {
    let engine = engine.inner().clone();
    blocking(move || {
        let Some(folder) = app
            .dialog()
            .file()
            .set_title("选择要检索的文件夹")
            .blocking_pick_folder()
        else {
            return Ok(false);
        };
        engine.add_root(&folder.into_path()?)?;
        Ok(true)
    })
    .await
}

#[tauri::command]
async fn remove_folder(engine: State<'_, Engine>, id: i64) -> Result<(), String> {
    let engine = engine.inner().clone();
    blocking(move || engine.remove_root(id)).await
}

#[tauri::command]
fn rescan(engine: State<'_, Engine>) -> Result<(), String> {
    engine
        .requeue_ocr()
        .and_then(|_| engine.rescan())
        .map_err(|error| error.to_string())
}

#[tauri::command]
async fn ocr_languages() -> Result<Vec<ocr::Language>, String> {
    blocking(ocr::languages).await
}

#[tauri::command]
async fn set_folder_ocr(
    engine: State<'_, Engine>,
    id: i64,
    language: Option<String>,
) -> Result<(), String> {
    let engine = engine.inner().clone();
    blocking(move || {
        if let Some(language) = language.as_deref() {
            if language != "auto" && !ocr::languages()?.iter().any(|item| item.id == language) {
                return Err("所选 OCR 语言当前不可用".into());
            }
        }
        engine.set_ocr(id, language.as_deref())
    })
    .await
}

#[tauri::command]
async fn shortcut_settings(app: AppHandle) -> Result<desktop::ShortcutSettings, String> {
    blocking(move || Ok(desktop::settings(&app))).await
}

#[tauri::command]
async fn set_global_shortcut(
    app: AppHandle,
    shortcut: String,
) -> Result<desktop::ShortcutSettings, String> {
    blocking(move || desktop::set_shortcut(&app, &shortcut)).await
}

#[tauri::command]
async fn copy_path(app: AppHandle, engine: State<'_, Engine>, id: i64) -> Result<(), String> {
    let engine = engine.inner().clone();
    blocking(move || {
        let path = query::source_path(&engine.db()?, id)?;
        app.clipboard().write_text(path)?;
        Ok(())
    })
    .await
}

#[tauri::command]
fn copy_fragment(app: AppHandle, text: String) -> Result<(), String> {
    if text.len() > 48_000 {
        return Err("片段过长".into());
    }
    app.clipboard()
        .write_text(text)
        .map_err(|error| error.to_string())
}

#[tauri::command]
async fn file_matches(
    engine: State<'_, Engine>,
    id: i64,
    query: String,
    offset: usize,
) -> Result<Vec<query::Match>, String> {
    let engine = engine.inner().clone();
    blocking(move || query::matches(&engine.db()?, id, &query, offset)).await
}

#[tauri::command]
async fn source_context(
    engine: State<'_, Engine>,
    id: i64,
    chunk_id: Option<i64>,
    page: Option<u32>,
    line_offset: Option<usize>,
) -> Result<Option<source::Context>, String> {
    let engine = engine.inner().clone();
    blocking(move || source::context(&engine.db()?, id, chunk_id, page, line_offset)).await
}

#[tauri::command]
async fn index_details(engine: State<'_, Engine>, id: i64) -> Result<index::IndexDetails, String> {
    let engine = engine.inner().clone();
    blocking(move || engine.details(id)).await
}

#[tauri::command]
async fn index_action(engine: State<'_, Engine>, id: i64, action: String) -> Result<(), String> {
    let engine = engine.inner().clone();
    blocking(move || engine.set_task(id, &action)).await
}

#[tauri::command]
async fn retry_index_file(engine: State<'_, Engine>, id: i64) -> Result<(), String> {
    let engine = engine.inner().clone();
    blocking(move || engine.retry_file(id)).await
}

#[tauri::command]
async fn exclude_folder(
    app: AppHandle,
    engine: State<'_, Engine>,
    id: i64,
) -> Result<bool, String> {
    let engine = engine.inner().clone();
    blocking(move || {
        let db = engine.db()?;
        let root: String =
            db.query_row("SELECT path FROM roots WHERE id=?", [id], |row| row.get(0))?;
        let folder = app
            .dialog()
            .file()
            .set_title("选择要排除的子文件夹")
            .set_directory(root)
            .blocking_pick_folder();
        if let Some(folder) = folder {
            engine.exclude(id, &folder.into_path()?)?;
            return Ok(true);
        }
        Ok(false)
    })
    .await
}

#[tauri::command]
async fn include_folder(engine: State<'_, Engine>, id: i64, path: String) -> Result<(), String> {
    let engine = engine.inner().clone();
    blocking(move || engine.include(id, &path)).await
}

#[tauri::command]
async fn search_presets(engine: State<'_, Engine>) -> Result<Vec<presets::Preset>, String> {
    let engine = engine.inner().clone();
    blocking(move || presets::list(&engine)).await
}

#[tauri::command]
async fn save_preset(
    engine: State<'_, Engine>,
    name: String,
    filters: presets::Filters,
) -> Result<(), String> {
    let engine = engine.inner().clone();
    blocking(move || presets::save(&engine, &name, filters)).await
}

#[tauri::command]
async fn delete_preset(engine: State<'_, Engine>, id: i64) -> Result<(), String> {
    let engine = engine.inner().clone();
    blocking(move || {
        engine
            .db()?
            .execute("DELETE FROM presets WHERE id=?", [id])?;
        Ok(())
    })
    .await
}

#[tauri::command]
fn hide_quick(app: AppHandle) {
    if let Some(window) = app.get_webview_window("quick") {
        let _ = window.hide();
    }
}

#[tauri::command]
fn show_main(app: AppHandle, query: String) {
    hide_quick(app.clone());
    desktop::focus_search_query(&app, query);
}

#[tauri::command]
async fn search(
    engine: State<'_, Engine>,
    request: query::SearchRequest,
) -> Result<query::SearchPage, String> {
    let engine = engine.inner().clone();
    blocking(move || query::search(&engine.db()?, &request)).await
}

#[tauri::command]
async fn preview(
    engine: State<'_, Engine>,
    id: i64,
    chunk_id: Option<i64>,
) -> Result<Option<query::Preview>, String> {
    let engine = engine.inner().clone();
    blocking(move || query::preview(&engine.db()?, id, chunk_id)).await
}

#[tauri::command]
async fn open_file(
    app: AppHandle,
    engine: State<'_, Engine>,
    id: i64,
    reveal: bool,
) -> Result<(), String> {
    let engine = engine.inner().clone();
    blocking(move || {
        let (path, category) = source::checked_path(&engine.db()?, id)?;
        if reveal {
            app.opener().reveal_item_in_dir(&path)?;
        } else {
            let ext = path
                .extension()
                .and_then(|ext| ext.to_str())
                .unwrap_or_default()
                .to_ascii_lowercase();
            if category != "folder"
                && matches!(
                    ext.as_str(),
                    "exe"
                        | "msi"
                        | "bat"
                        | "cmd"
                        | "ps1"
                        | "com"
                        | "scr"
                        | "lnk"
                        | "url"
                        | "vbs"
                        | "js"
                        | "wsf"
                        | "hta"
                        | "reg"
                        | "cpl"
                        | "appref-ms"
                )
            {
                app.opener().reveal_item_in_dir(&path)?;
            } else {
                app.opener()
                    .open_path(path.to_string_lossy().into_owned(), None::<&str>)?;
            }
        }
        Ok(())
    })
    .await
}

fn main() {
    let arguments: Vec<_> = std::env::args_os().skip(1).collect();
    if arguments.first().is_some_and(|value| value == "--vision") {
        vision::worker(&arguments[1..]);
        return;
    }
    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _, _| {
            desktop::focus_search(app)
        }))
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_clipboard_manager::init())
        .plugin(
            tauri_plugin_global_shortcut::Builder::new()
                .with_handler(|app, _, event| {
                    if event.state == tauri_plugin_global_shortcut::ShortcutState::Pressed {
                        desktop::focus_quick(app);
                    }
                })
                .build(),
        )
        .on_window_event(desktop::window_event)
        .setup(|app| {
            let data = app.path().app_local_data_dir()?;
            std::fs::create_dir_all(&data)?;
            app.manage(Engine::start(data.join("search.sqlite3")).map_err(std::io::Error::other)?);
            desktop::setup(app.handle()).map_err(std::io::Error::other)?;
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            status,
            add_folder,
            remove_folder,
            rescan,
            search,
            preview,
            open_file,
            copy_path,
            ocr_languages,
            set_folder_ocr,
            shortcut_settings,
            set_global_shortcut,
            copy_fragment,
            file_matches,
            source_context,
            index_details,
            index_action,
            retry_index_file,
            exclude_folder,
            include_folder,
            search_presets,
            save_preset,
            delete_preset,
            hide_quick,
            show_main
        ])
        .run(tauri::generate_context!())
        .expect("启动本地搜索失败");
}
