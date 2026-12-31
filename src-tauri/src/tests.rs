use crate::{
    index::Engine,
    query::{self, Hit, SearchRequest},
};
use std::{
    fs,
    io::Write,
    path::Path,
    time::{Duration, Instant},
};

fn request(query: &str, mode: &str) -> SearchRequest {
    SearchRequest {
        query: query.into(),
        root_id: None,
        category: None,
        mode: mode.into(),
        page: 0,
        extensions: Vec::new(),
        modified_from: None,
        modified_until: None,
        sort: String::new(),
    }
}

fn find(engine: &Engine, value: &str, mode: &str) -> Vec<Hit> {
    query::search(&engine.db().unwrap(), &request(value, mode))
        .unwrap()
        .hits
}

fn wait_for(mut ready: impl FnMut() -> bool) -> Duration {
    wait_with_timeout(&mut ready, Duration::from_secs(5))
}

fn wait_with_timeout(mut ready: impl FnMut() -> bool, timeout: Duration) -> Duration {
    let start = Instant::now();
    while start.elapsed() < timeout {
        if ready() {
            return start.elapsed();
        }
        std::thread::sleep(Duration::from_millis(35));
    }
    panic!("index update did not arrive within {timeout:?}");
}

#[test]
fn folders_presets_context_and_index_controls() {
    let directory = tempfile::tempdir().unwrap();
    let folder = directory.path().join("资料");
    let contracts = folder.join("合同");
    fs::create_dir_all(&contracts).unwrap();
    let note = contracts.join("付款.txt");
    let text = format!(
        "说明\n付款日期一\n付款日期补充\n{}\n付款日期二\n",
        "填充".repeat(600)
    );
    fs::write(&note, text).unwrap();
    make_xlsx(&folder.join("报价.xlsx"));
    let engine = Engine::start(directory.path().join("index.sqlite3")).unwrap();
    engine.add_root(&folder).unwrap();
    wait_for(|| {
        engine
            .status()
            .is_ok_and(|s| s.files == 2 && s.pending == 0)
    });
    let root = engine.status().unwrap().roots[0].id;
    let folder_hit = find(&engine, "ht", "name")
        .into_iter()
        .find(|hit| hit.category == "folder")
        .unwrap();
    assert_eq!(folder_hit.name, "合同");
    assert_eq!(folder_hit.matched, "pinyin");
    assert!(
        crate::source::checked_path(&engine.db().unwrap(), folder_hit.id)
            .unwrap()
            .0
            .is_dir()
    );
    let file = find(&engine, "付款日期", "body").remove(0);
    let db = engine.db().unwrap();
    let fragments = query::matches(&db, file.id, "付款日期", 0).unwrap();
    assert_eq!(fragments.len(), 3);
    assert!(fragments
        .iter()
        .any(|fragment| fragment.body == "付款日期补充" && fragment.line_offset == 2));
    let first = fragments
        .iter()
        .find(|fragment| fragment.body.contains("付款日期一"))
        .unwrap();
    match crate::source::context(&db, file.id, Some(first.id), None, Some(1))
        .unwrap()
        .unwrap()
    {
        crate::source::Context::Text { line, lines, .. } => {
            assert_eq!(line, 2);
            assert!(lines.iter().any(|line| line.contains("付款日期一")));
        }
        _ => panic!("expected text source"),
    }
    let quote = find(&engine, "57193", "body").remove(0);
    match crate::source::context(&db, quote.id, quote.chunk_id, None, None)
        .unwrap()
        .unwrap()
    {
        crate::source::Context::Sheet { row, rows, .. } => {
            assert_eq!(row, 26);
            assert!(rows
                .iter()
                .flat_map(|row| &row.cells)
                .any(|cell| cell.selected && cell.address == "AA27" && cell.value == "57193"));
        }
        _ => panic!("expected workbook source"),
    }
    crate::presets::save(
        &engine,
        " 近期 PDF ",
        crate::presets::Filters {
            scope: Some(root),
            category: None,
            mode: "all".into(),
            extensions: "pdf".into(),
            from: String::new(),
            to: String::new(),
            sort: "newest".into(),
            days: Some(30),
        },
    )
    .unwrap();
    assert_eq!(
        crate::presets::list(&engine).unwrap()[0].filters.days,
        Some(30)
    );
    engine.set_task(root, "paused").unwrap();
    engine.retry_file(file.id).unwrap();
    assert_eq!(engine.details(root).unwrap().pending, 1);
    assert!(find(&engine, "付款日期", "body").is_empty());
    engine.set_task(root, "cancelled").unwrap();
    assert_eq!(engine.status().unwrap().roots[0].task_state, "cancelled");
    engine.set_task(root, "running").unwrap();
    wait_for(|| !find(&engine, "付款日期", "body").is_empty());
    engine.exclude(root, &contracts).unwrap();
    assert!(find(&engine, "ht", "name").is_empty());
    assert!(find(&engine, "付款日期", "body").is_empty());
    assert_eq!(engine.details(root).unwrap().excluded.len(), 1);
    engine
        .include(root, &crate::index::readable_path(&contracts))
        .unwrap();
    wait_for(|| !find(&engine, "付款日期", "body").is_empty());
}

#[cfg(windows)]
#[test]
fn searches_image_and_scanned_pdf_and_removes_only_ocr_results() {
    if std::env::var_os("LOCAL_SEARCH_VISION_EXE").is_none() {
        println!(
            "skipped isolated OCR fixture: set LOCAL_SEARCH_VISION_EXE to a built application"
        );
        return;
    }
    let available = crate::ocr::languages().unwrap();
    println!("available OCR languages: {available:?}");
    let language = available.iter().find(|lang| lang.id.starts_with("win:en"));
    let Some(language) = language else {
        println!("skipped OCR fixture: no English engine installed");
        return;
    };
    let temp = tempfile::tempdir().unwrap();
    let folder = temp.path().join("ocr");
    fs::create_dir(&folder).unwrap();
    fs::write(
        folder.join("扫描单.png"),
        include_bytes!("fixtures/ocr-scan.png"),
    )
    .unwrap();
    fs::write(
        folder.join("扫描版.pdf"),
        include_bytes!("fixtures/ocr-scan.pdf"),
    )
    .unwrap();
    fs::write(folder.join("原生文字.txt"), "验收正文保持 searchable").unwrap();
    let engine = Engine::start(temp.path().join("ocr.sqlite3")).unwrap();
    engine.add_root(&folder).unwrap();
    wait_for(|| {
        engine
            .status()
            .is_ok_and(|status| status.files == 3 && status.pending == 0)
    });
    assert!(find(&engine, "northwind", "body").is_empty());
    let root_id = engine.status().unwrap().roots[0].id;
    engine.set_ocr(root_id, Some(&language.id)).unwrap();
    wait_with_timeout(
        || engine.status().is_ok_and(|status| status.ocr_pending == 0),
        Duration::from_secs(30),
    );
    let hits = find(&engine, "northwind", "body");
    let statuses = find(&engine, "", "all")
        .iter()
        .map(|file| format!("{}: {} {}", file.name, file.ocr_status, file.ocr_detail))
        .collect::<Vec<_>>();
    assert_eq!(hits.len(), 2, "{statuses:?}");
    println!(
        "English OCR verified on PNG and scanned PDF using {}",
        language.name
    );
    let page = hits.iter().find(|hit| hit.extension == "pdf").unwrap();
    assert_eq!(page.location, "第 1 页 · OCR");
    assert_eq!(
        query::preview(&engine.db().unwrap(), page.id, page.chunk_id)
            .unwrap()
            .unwrap()
            .source,
        "ocr"
    );

    if let Some(chinese) = available
        .iter()
        .find(|lang| lang.id.starts_with("win:zh-Hans"))
    {
        engine.set_ocr(root_id, Some(&chinese.id)).unwrap();
        wait_with_timeout(
            || engine.status().is_ok_and(|status| status.ocr_pending == 0),
            Duration::from_secs(30),
        );
        assert_eq!(find(&engine, "验收记录", "body").len(), 2);
        println!(
            "Chinese OCR verified on PNG and scanned PDF using {}",
            chinese.name
        );
    }
    engine.set_ocr(root_id, None).unwrap();
    assert!(find(&engine, "northwind", "body").is_empty());
    assert!(find(&engine, "验收记录", "body").is_empty());
    assert_eq!(find(&engine, "验收正文", "body").len(), 1);
}

#[cfg(windows)]
#[test]
fn resumes_pdf_ocr_from_persisted_page() {
    if std::env::var_os("LOCAL_SEARCH_VISION_EXE").is_none() {
        return;
    }
    let Some(english) = crate::ocr::languages()
        .unwrap()
        .into_iter()
        .find(|lang| lang.id.starts_with("win:en"))
    else {
        return;
    };
    let temp = tempfile::tempdir().unwrap();
    let folder = temp.path().join("documents");
    fs::create_dir(&folder).unwrap();
    fs::write(
        folder.join("六页扫描.pdf"),
        include_bytes!("fixtures/ocr-multipage.pdf"),
    )
    .unwrap();
    let path = temp.path().join("index.sqlite3");
    let engine = Engine::start(path.clone()).unwrap();
    engine.add_root(&folder).unwrap();
    wait_for(|| {
        engine
            .status()
            .is_ok_and(|status| status.files == 1 && status.pending == 0)
    });
    let root = engine.status().unwrap().roots[0].id;
    engine.set_ocr(root, Some(&english.id)).unwrap();
    let page = |engine: &Engine| {
        engine
            .db()
            .unwrap()
            .query_row(
                "SELECT ocr_page FROM files WHERE extension='pdf'",
                [],
                |row| row.get::<_, u32>(0),
            )
            .unwrap()
    };
    wait_for(|| page(&engine) > 0);
    engine.set_task(root, "paused").unwrap();
    let checkpoint = page(&engine);
    assert!(checkpoint < 6);
    drop(engine);
    let engine = Engine::start(path).unwrap();
    assert_eq!(page(&engine), checkpoint);
    assert_eq!(engine.status().unwrap().roots[0].task_state, "paused");
    engine.set_task(root, "running").unwrap();
    wait_with_timeout(|| page(&engine) == 6, Duration::from_secs(15));
    let file = find(&engine, "northwind", "body").remove(0);
    let hits = query::matches(&engine.db().unwrap(), file.id, "northwind", 0).unwrap();
    assert_eq!(hits.len(), 6);
    assert!(hits
        .iter()
        .any(|fragment| fragment.location == "第 6 页 · OCR"));
    match crate::source::context(&engine.db().unwrap(), file.id, None, Some(6), None)
        .unwrap()
        .unwrap()
    {
        crate::source::Context::Image { page, total, image } => {
            assert_eq!((page, total), (6, 6));
            assert!(image.starts_with("data:image/png;base64,"));
        }
        _ => panic!("expected rendered PDF page"),
    }
}

fn make_docx(path: &Path) {
    let mut archive = zip::ZipWriter::new(fs::File::create(path).unwrap());
    archive
        .start_file(
            "word/document.xml",
            zip::write::SimpleFileOptions::default(),
        )
        .unwrap();
    archive
        .write_all(br#"<?xml version="1.0" encoding="UTF-8"?>"#)
        .unwrap();
    archive.write_all("<w:document xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\"><w:body><w:p><w:r><w:t>会议纪要：春季采购预算 &amp; 预算复核</w:t></w:r></w:p></w:body></w:document>".as_bytes()).unwrap();
    archive.finish().unwrap();
}

fn make_pdf(path: &Path) {
    let content = "BT /F1 12 Tf 72 720 Td (invoice reference FEATHER) Tj ET";
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_owned(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 5 0 R >> >> /Contents 4 0 R >>".to_owned(),
        format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_owned(),
    ];
    let mut pdf = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::new();
    for (index, object) in objects.iter().enumerate() {
        offsets.push(pdf.len());
        write!(pdf, "{} 0 obj\n{object}\nendobj\n", index + 1).unwrap();
    }
    let xref = pdf.len();
    write!(pdf, "xref\n0 6\n0000000000 65535 f \n").unwrap();
    for offset in offsets {
        writeln!(pdf, "{offset:010} 00000 n ").unwrap();
    }
    write!(
        pdf,
        "trailer\n<< /Size 6 /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n"
    )
    .unwrap();
    fs::write(path, pdf).unwrap();
}

fn write_office(path: &Path, parts: &[(&str, &str)]) {
    let mut archive = zip::ZipWriter::new(fs::File::create(path).unwrap());
    for (path, content) in parts {
        archive
            .start_file(*path, zip::write::SimpleFileOptions::default())
            .unwrap();
        archive.write_all(content.as_bytes()).unwrap();
    }
    archive.finish().unwrap();
}

fn make_xlsx(path: &Path) {
    fs::write(path, include_bytes!("fixtures/quotes.xlsx")).unwrap();
}

fn make_pptx(path: &Path) {
    write_office(
        path,
        &[
            (
                "ppt/presentation.xml",
                r#"<p:presentation xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><p:sldIdLst><p:sldId id="258" r:id="rId2"/><p:sldId id="257" r:id="rId1"/></p:sldIdLst></p:presentation>"#,
            ),
            (
                "ppt/_rels/presentation.xml.rels",
                r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide" Target="slides/slide1.xml"/><Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide" Target="/ppt/slides/slide2.xml"/></Relationships>"#,
            ),
            (
                "ppt/slides/slide1.xml",
                r#"<p:sld xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"><a:p><a:r><a:t>交付 &amp; 回归验收</a:t></a:r></a:p></p:sld>"#,
            ),
            (
                "ppt/slides/slide2.xml",
                r#"<p:sld xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"><a:p><a:r><a:t>项目回顾</a:t></a:r></a:p></p:sld>"#,
            ),
        ],
    );
}

#[test]
fn migrates_v01_and_combines_office_locations_phrase_filters_and_order() {
    let temp = tempfile::tempdir().unwrap();
    let primary = temp.path().join("交付资料");
    let secondary = temp.path().join("另一项目");
    fs::create_dir(&primary).unwrap();
    fs::create_dir(&secondary).unwrap();
    let sheet = primary.join("工作簿.xlsx");
    make_xlsx(&sheet);
    make_pptx(&primary.join("项目总结.pptx"));
    fs::write(
        primary.join("回款通知.txt"),
        "新的回款 条款已核对。\n回归验收通过",
    )
    .unwrap();
    fs::write(primary.join("回款.txt"), "回款与审批条款各有说明。").unwrap();
    fs::write(secondary.join("别的回款.txt"), "回款 条款已核对").unwrap();

    let database = temp.path().join("v01.sqlite3");
    {
        let legacy = crate::index::connection(&database).unwrap();
        legacy.execute_batch(include_str!("schema.sql")).unwrap();
        legacy
            .execute(
                "INSERT INTO roots(id,path,path_id) VALUES(1,?1,?2)",
                rusqlite::params![
                    primary.to_string_lossy(),
                    primary.to_string_lossy().to_lowercase()
                ],
            )
            .unwrap();
        let legacy_path = crate::index::readable_path(&sheet);
        legacy.execute("INSERT INTO files(id,root_id,path,path_id,name,name_key,path_key,extension,category,size,modified,status)
            VALUES(2,1,?1,?2,'工作簿.xlsx','工作簿.xlsx',?2,'xlsx','table',?3,?4,'name')",
            rusqlite::params![legacy_path,legacy_path.to_lowercase(),fs::metadata(&sheet).unwrap().len(),crate::index::modified(&fs::metadata(&sheet).unwrap())]).unwrap();
    }
    let engine = Engine::start(database).unwrap();
    engine.add_root(&secondary).unwrap();
    wait_for(|| {
        engine
            .status()
            .is_ok_and(|s| s.files == 5 && s.pending == 0)
    });
    let cell = find(&engine, "海棠", "body")
        .into_iter()
        .next()
        .unwrap_or_else(|| {
            let file = find(&engine, "工作簿.xlsx", "name").remove(0);
            panic!(
                "spreadsheet was not searchable: {} {}",
                file.status, file.detail
            )
        });
    assert_eq!(cell.id, 2);
    assert_eq!(cell.location, "华东报价 · B27");
    assert_eq!(
        find(&engine, "57193", "body")[0].location,
        "华东报价 · AA27"
    );
    assert_eq!(
        find(&engine, "华东报价", "body")[0].location,
        "工作表 · 华东报价"
    );
    assert_eq!(
        find(&engine, "项目回顾", "body")[0].location,
        "第 1 张幻灯片"
    );
    assert!(find(&engine, "回归验收", "body")
        .iter()
        .any(|hit| hit.location == "第 2 张幻灯片"));
    assert_eq!(find(&engine, "回款", "all")[0].name, "回款.txt");

    assert_eq!(find(&engine, "“回款 条款”", "body").len(), 2);
    assert_eq!(find(&engine, "回款 条款", "body").len(), 3);
    assert_eq!(find(&engine, "\"审批条款\"", "body")[0].name, "回款.txt");
    let mut filters = request("\"回款 条款\"", "body");
    filters.root_id = Some(1);
    filters.extensions = vec![".TXT".into()];
    filters.category = Some("document".into());
    filters.sort = "name".into();
    let db = engine.db().unwrap();
    let target = query::search(&db, &filters).unwrap().hits.remove(0);
    assert_eq!(target.name, "回款通知.txt");
    filters.modified_from = Some(target.modified + 1);
    assert!(query::search(&db, &filters).unwrap().hits.is_empty());
    filters.modified_from = None;
    filters.modified_until = Some(target.modified);
    assert!(query::search(&db, &filters).unwrap().hits.is_empty());
    let recent = query::search(&db, &request("", "all")).unwrap().hits;
    assert_eq!(recent.len(), 5);
    assert!(recent
        .windows(2)
        .all(|two| two[0].modified >= two[1].modified));
    assert!(engine
        .status()
        .unwrap()
        .roots
        .iter()
        .all(|root| root.ocr_language.is_none()));
    assert_eq!(
        db.pragma_query_value(None, "user_version", |row| row.get::<_, u32>(0))
            .unwrap(),
        5
    );
}

#[test]
fn indexes_chinese_paths_docx_and_pdf_and_updates_changes() {
    let temp = tempfile::tempdir().unwrap();
    let folder = temp.path().join("我的资料");
    let reports = folder.join("季度报告");
    fs::create_dir_all(&reports).unwrap();
    let note = reports.join("报价说明.txt");
    fs::write(
        &note,
        "报价文件\n包含长期采购预算和税率说明。\nget_customer_id",
    )
    .unwrap();
    fs::write(reports.join("报价.png"), []).unwrap();
    make_docx(&reports.join("春季纪要.docx"));
    make_pdf(&reports.join("账单.pdf"));
    let engine = Engine::start(temp.path().join("index.sqlite3")).unwrap();
    engine.add_root(&folder).unwrap();
    assert!(engine.add_root(&reports).is_err());
    wait_for(|| {
        engine
            .status()
            .is_ok_and(|s| s.files == 4 && s.pending == 0)
    });
    assert_eq!(find(&engine, "报价", "name").len(), 2);
    assert_eq!(find(&engine, "报价说明", "all")[0].name, "报价说明.txt");
    let report_hits = find(&engine, "季度报告", "name");
    assert_eq!(
        report_hits
            .iter()
            .filter(|hit| hit.category != "folder")
            .count(),
        4
    );
    assert!(report_hits.iter().any(|hit| hit.category == "folder"));
    assert_eq!(find(&engine, "采购预算", "body").len(), 2);
    assert_eq!(find(&engine, "customer", "body")[0].name, "报价说明.txt");
    let result = find(&engine, "feather", "body").remove(0);
    let preview = query::preview(&engine.db().unwrap(), result.id, result.chunk_id)
        .unwrap()
        .unwrap();
    assert!(
        preview.from_match && preview.location == "第 1 页" && preview.body.contains("FEATHER")
    );
    let mut only_image = request("报价", "all");
    only_image.category = Some("image".into());
    assert_eq!(
        query::search(&engine.db().unwrap(), &only_image)
            .unwrap()
            .hits[0]
            .name,
        "报价.png"
    );

    fs::write(&note, "最新发票校验记录").unwrap();
    let updated = wait_for(|| !find(&engine, "校验记录", "body").is_empty());
    println!("small file watcher update: {updated:?}");
    assert!(find(&engine, "customer", "body").is_empty());
    let renamed = reports.join("新报价.txt");
    fs::rename(&note, &renamed).unwrap();
    wait_for(|| {
        find(&engine, "新报价", "name").len() == 1 && find(&engine, "报价说明", "name").is_empty()
    });
    fs::remove_file(&renamed).unwrap();
    wait_for(|| {
        find(&engine, "校验记录", "body").is_empty() && find(&engine, "新报价", "name").is_empty()
    });

    let root_id = engine.status().unwrap().roots[0].id;
    drop(engine);
    fs::remove_file(reports.join("账单.pdf")).unwrap();
    let engine = Engine::start(temp.path().join("index.sqlite3")).unwrap();
    wait_for(|| find(&engine, "feather", "body").is_empty() && engine.status().unwrap().files == 2);
    engine.remove_root(root_id).unwrap();
    assert_eq!(engine.status().unwrap().files, 0);
    assert!(find(&engine, "采购预算", "body").is_empty());
    assert!(reports.join("春季纪要.docx").is_file());
}

#[test]
#[ignore = "synthetic 50,000 path query benchmark"]
fn benchmark_warm_queries() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("benchmark.sqlite3");
    let engine = Engine::start(path).unwrap();
    let mut db = engine.db().unwrap();
    let tx = db.transaction().unwrap();
    tx.execute(
        "INSERT INTO roots(id,path,path_id) VALUES (1,'D:\\验收样本','d:\\验收样本')",
        [],
    )
    .unwrap();
    for index in 0..50_000 {
        let name = format!(
            "{}_{index:05}.txt",
            if index % 8 == 0 {
                "地区报价"
            } else {
                "合同目录"
            }
        );
        let path = format!("D:\\验收样本\\{name}");
        tx.execute("INSERT INTO files(id,root_id,path,path_id,name,name_key,path_key,extension,category,size,modified,status)
                    VALUES(?1,1,?2,?3,?4,?4,?3,'txt','document',260,?1,?5)",
            rusqlite::params![index + 1, path, path.to_lowercase(), name, if index < 5_000 { "indexed" } else { "name" }]).unwrap();
        if index < 5_000 {
            let body = if index % 12 == 0 {
                "季度评审记录。采购预算需要在下周确认。"
            } else {
                "请查阅供应商记录和合同信息。"
            };
            let (tokens, pairs) = crate::parse::index_terms(body);
            tx.execute(
                "INSERT INTO chunks(id,file_id,location,body) VALUES(?1,?1,'自第 1 行',?2)",
                rusqlite::params![index + 1, body],
            )
            .unwrap();
            tx.execute(
                "INSERT INTO body_fts(rowid,tokens,pairs) VALUES(?,?,?)",
                rusqlite::params![index + 1, tokens, pairs],
            )
            .unwrap();
        }
    }
    tx.commit().unwrap();
    for (value, mode) in [
        ("报价", "all"),
        ("地区报价", "name"),
        ("采购预算", "body"),
        ("供应商", "all"),
    ] {
        let mut timings = Vec::new();
        assert!(!find(&engine, value, mode).is_empty());
        for _ in 0..40 {
            let then = Instant::now();
            assert!(!find(&engine, value, mode).is_empty());
            timings.push(then.elapsed());
        }
        timings.sort();
        println!("{value} ({mode}) p95: {:?}", timings[37]);
    }
}
