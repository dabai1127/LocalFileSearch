# 本地搜索 0.5.0

适用于 Windows 10/11 x64 的本地文件检索工具。使用 Tauri 2、Svelte 5 和 Rust，检索层采用 SQLite FTS5、Jieba 和字符二元组。安装并已有 WebView2 运行时后，可断网搜索。

![](https://github.com/dabai1127/LocalFileSearch/blob/main/preview.png?raw=true)

## 使用

1. 双击 `release/LocalFileSearch-0.5.0-x64-setup.exe` 安装并启动，也可运行 `release/LocalFileSearch-0.5.0-x64-portable.exe`。如果旧版还在运行，可右键系统托盘图标退出。旧版目录和普通正文索引会自动升级，已有 OCR 结果会用新引擎重新识别。
2. 选择要搜索的文件夹。文件名和路径会先出现，支持的正文在后台继续索引。
3. 输入关键词，使用「文件名与路径」或「正文」切换匹配范围。用引号包住短语可精确匹配。点击「筛选与排序」可组合目录、扩展名和修改日期。
4. 点击目录旁的移除按钮可清除该目录的索引，原文件会保留。左下角的刷新按钮可手动校准索引。
5. 点击结果查看命中片段，用上下按钮切换匹配，或展开片段列表。PDF 和扫描件可以查看原图、翻页和放大。文本显示命中行附近的正文，XLSX 显示命中单元格、首行和相邻单元格。

文件夹可按名称和路径查找。输入中文名称的拼音首字母，如 `ht`，也可找到「合同」文件夹和同名文件。在「筛选与排序」中可以保存目录、类型、扩展名、排序和日期条件。保存「最近 30 天」会按使用时的日期重新计算。

可执行文件、脚本和快捷方式的打开操作会定位到资源管理器，由你决定是否运行。

## 快捷键和托盘

- `Ctrl+Alt+Space` 全局打开快速搜索浮窗，再按一次或按 Esc 隐藏。热键可在「设置」中更改或关闭。「在主窗口查看」会带入当前关键词。`Ctrl+K` 聚焦主窗口搜索框。
- `↑` / `↓` 选择结果，`Enter` 打开，`Ctrl+Enter` 定位，`Ctrl+Shift+C` 复制选中文件的路径。
- 点击关闭按钮会隐藏窗口并继续维护索引。右键系统托盘图标可退出。

## 离线 OCR

在「设置」的「离线 OCR」中为需要识别的目录选择语言。默认关闭。

OCR 使用 Windows 内置的 WinRT `Windows.Media.Ocr`，图像和文字只在本机处理。选择与文档相符的语言。自动模式优先使用已安装的简体中文识别语言。缺少识别语言时，可在 Windows「时间和语言 → 语言和区域」的对应语言选项中安装 OCR 或文字识别功能，再回到应用刷新。

启用后可搜索 PNG、JPG、BMP、TIFF、WebP、GIF 图片及 PDF 扫描页。PDF 结果标注识别页码。关闭某目录的 OCR 会清除该目录的识别片段，普通正文索引会保留。

## 索引管理

左下角的「索引管理」显示已扫描项目、待处理数量、异常原因和 PDF 的 OCR 页进度。暂停会保留现有索引和已完成页，继续时从最后提交的页开始。取消会停止该目录的自动处理，点「重新开始」可以重新校对。可以重试单个文件，或排除选定目录内的子文件夹。排除时会移除该子目录已有的搜索结果，原文件会保留。

## 索引范围

- 所选目录下的文件都可按名称和路径查找，符号链接、目录联接和其他 Windows 重解析点会跳过。
- 正文支持纯文本、Markdown、日志、常见源码、CSV、DOCX、XLSX、PPTX 和有文本层的 PDF。XLSX 命中标注工作表和单元格，PPTX 命中标注幻灯片顺序，其他正文标注页码或片段起始行、段。
- 文本最多读取前 2 MiB。Office 文档和 PDF 文字层提取上限为 16 MiB，XLSX 每份最多索引 12,000 条工作表名及非空单元格。PDF 检索前 300 页，其他普通文档最多索引 800 个片段。OCR 输入上限为每份 32 MiB，PDF 最多检查前 300 页。文件名索引仍包含达到上限的文件。
- 索引保存在 `%LOCALAPPDATA%\local.files.search\search.sqlite3`，其中包括文件路径和提取的正文片段。启动时校对目录，运行时监听变更，并定期核对目录补偿漏报。

## 构建与测试

准备 Node.js 22、Rust stable 的 MSVC 工具链、Visual Studio C++ 桌面构建工具和 Windows SDK。

```powershell
npm ci
npm run tauri dev
npm run tauri build -- --ci
cargo test --manifest-path src-tauri/Cargo.toml -- --nocapture
cargo test --manifest-path src-tauri/Cargo.toml benchmark_warm_queries -- --ignored --nocapture
```

打包产物由 Tauri 输出到 `src-tauri/target/release/bundle/nsis/`。首次打包会下载 NSIS 工具。代码和程序没有运行时网络服务依赖。

Rust 测试覆盖中文关键词、精确短语、文件夹拼音、原文定位、筛选保存、索引控制、旧索引升级和文件变更。运行 Windows OCR 集成测试时，将 `LOCAL_SEARCH_VISION_EXE` 指向已构建的本地搜索可执行文件。合成基准包含 5 万条路径和 5 千份已索引正文。
