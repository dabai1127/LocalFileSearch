use crate::index::Result;
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Language {
    pub id: String,
    pub name: String,
}

#[derive(Deserialize, Serialize, Default)]
pub struct Page {
    pub image: Option<String>,
    pub text: String,
    pub total: u32,
}

#[derive(Deserialize, Serialize)]
struct Reply {
    page: Option<Page>,
    languages: Vec<Language>,
    error: Option<String>,
}

pub fn languages() -> Result<Vec<Language>> {
    Ok(call("languages", None, 0, "")?.languages)
}

pub fn page(path: &Path, number: u32, language: Option<&str>) -> Result<Page> {
    let mode = if language.is_some() {
        "recognize"
    } else {
        "render"
    };
    call(mode, Some(path), number, language.unwrap_or_default())?
        .page
        .ok_or_else(|| "未返回原文页面".into())
}

pub fn page_count(path: &Path) -> Result<u32> {
    call("info", Some(path), 1, "")?
        .page
        .map(|page| page.total)
        .ok_or_else(|| "未返回 PDF 页数".into())
}

fn call(mode: &str, path: Option<&Path>, number: u32, language: &str) -> Result<Reply> {
    #[cfg(windows)]
    use std::os::windows::process::CommandExt;
    use std::{
        io::Read,
        process::{Command, Stdio},
        time::{Duration, Instant},
    };
    let executable = if cfg!(test) {
        std::env::var_os("LOCAL_SEARCH_VISION_EXE")
            .map(std::path::PathBuf::from)
            .unwrap_or(std::env::current_exe()?)
    } else {
        std::env::current_exe()?
    };
    let mut command = Command::new(executable);
    command
        .args(["--vision", mode, &number.to_string(), language])
        .arg(path.unwrap_or(Path::new("")))
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .stdin(Stdio::null());
    #[cfg(windows)]
    command.creation_flags(0x08000000);
    let mut child = command.spawn()?;
    let pipe = child.stdout.take().ok_or("无法读取图像进程输出")?;
    let reader = std::thread::spawn(move || {
        let mut value = String::new();
        pipe.take(20_000_000).read_to_string(&mut value)?;
        Ok::<_, std::io::Error>(value)
    });
    let started = Instant::now();
    loop {
        if let Some(status) = child.try_wait()? {
            if !status.success() {
                return Err(format!("Windows 图像进程失败（{status}）").into());
            }
            break;
        }
        if started.elapsed() > Duration::from_secs(35) {
            let _ = child.kill();
            let _ = child.wait();
            return Err("Windows 图像处理超时".into());
        }
        std::thread::sleep(Duration::from_millis(18));
    }
    let value = reader.join().map_err(|_| "无法读取图像进程输出")??;
    let reply: Reply = serde_json::from_str(&value)?;
    if let Some(error) = reply.error {
        return Err(error.into());
    }
    Ok(reply)
}

pub fn worker(args: &[std::ffi::OsString]) {
    let result = native::run(args).unwrap_or_else(|error| Reply {
        page: None,
        languages: Vec::new(),
        error: Some(error.to_string()),
    });
    let _ = serde_json::to_writer(std::io::stdout().lock(), &result);
}

#[cfg(windows)]
mod native {
    use super::*;
    use base64::{engine::general_purpose::STANDARD, Engine as _};
    use windows::{
        core::{Interface, HSTRING},
        Data::Pdf::{PdfDocument, PdfPageRenderOptions},
        Globalization::Language as WinLanguage,
        Graphics::Imaging::{
            BitmapAlphaMode, BitmapDecoder, BitmapEncoder, BitmapPixelFormat, BitmapTransform,
            ColorManagementMode, ExifOrientationMode, SoftwareBitmap,
        },
        Media::Ocr::OcrEngine,
        Storage::{
            StorageFile,
            Streams::{DataReader, IRandomAccessStream, InMemoryRandomAccessStream},
        },
        Win32::System::WinRT::{RoInitialize, RoUninitialize, RO_INIT_MULTITHREADED},
    };

    struct Apartment;
    impl Drop for Apartment {
        fn drop(&mut self) {
            unsafe { RoUninitialize() }
        }
    }

    fn tongues() -> Result<Vec<Language>> {
        let list = OcrEngine::AvailableRecognizerLanguages()?;
        (0..list.Size()?)
            .map(|i| {
                let item = list.GetAt(i)?;
                Ok(Language {
                    id: format!("win:{}", item.LanguageTag()?),
                    name: item.NativeName()?.to_string_lossy(),
                })
            })
            .collect()
    }

    fn engine(preference: &str) -> Result<OcrEngine> {
        let tag = if preference == "auto" {
            let installed = tongues()?;
            installed
                .iter()
                .find(|item| item.id.starts_with("win:zh-Hans"))
                .or_else(|| installed.first())
                .map(|item| item.id.clone())
                .ok_or("缺少 Windows OCR 语言，请在 Windows 语言设置中安装文字识别")?
        } else {
            preference.to_owned()
        };
        let tag = tag.strip_prefix("win:").ok_or("OCR 语言无效")?;
        let language = WinLanguage::CreateLanguage(&HSTRING::from(tag))?;
        if !OcrEngine::IsLanguageSupported(&language)? {
            return Err("所选 Windows OCR 语言包未安装".into());
        }
        Ok(OcrEngine::TryCreateFromLanguage(&language)?)
    }

    fn pdf_stream(file: &StorageFile, number: u32, max: u32) -> Result<(IRandomAccessStream, u32)> {
        let document = PdfDocument::LoadFromFileAsync(file)?.join()?;
        let total = document.PageCount()?;
        if number == 0 || number > total {
            return Err("PDF 页码超出范围".into());
        }
        let page = document.GetPage(number - 1)?;
        let size = page.Size()?;
        let scale = max as f32 / size.Width.max(size.Height).max(1.0);
        let options = PdfPageRenderOptions::new()?;
        options.SetDestinationWidth((size.Width * scale).max(1.0) as u32)?;
        options.SetDestinationHeight((size.Height * scale).max(1.0) as u32)?;
        let stream = InMemoryRandomAccessStream::new()?;
        page.RenderWithOptionsToStreamAsync(&stream, &options)?
            .join()?;
        Ok((stream.into(), total))
    }

    fn png(stream: &IRandomAccessStream) -> Result<String> {
        let reader = DataReader::CreateDataReader(&stream.GetInputStreamAt(0)?)?;
        let length = u32::try_from(stream.Size()?)?;
        if length > 13_000_000 {
            return Err("预览图超过大小限制".into());
        }
        let read = reader.LoadAsync(length)?.join()?;
        let mut value = vec![0; read as usize];
        reader.ReadBytes(&mut value)?;
        Ok(format!("data:image/png;base64,{}", STANDARD.encode(value)))
    }

    pub(super) fn run(args: &[std::ffi::OsString]) -> Result<Reply> {
        unsafe {
            RoInitialize(RO_INIT_MULTITHREADED)?;
        }
        let _apartment = Apartment;
        let mode = args
            .first()
            .and_then(|value| value.to_str())
            .unwrap_or_default();
        if mode == "languages" {
            return Ok(Reply {
                page: None,
                languages: tongues()?,
                error: None,
            });
        }
        let number = args
            .get(1)
            .and_then(|value| value.to_str())
            .and_then(|value| value.parse::<u32>().ok())
            .unwrap_or(1);
        let lang = args
            .get(2)
            .and_then(|value| value.to_str())
            .unwrap_or("auto");
        let path = Path::new(args.get(3).ok_or("缺少原文文件")?);
        let path_key = crate::index::readable_path(path);
        let file = StorageFile::GetFileFromPathAsync(&HSTRING::from(path_key))?.join()?;
        if mode == "info" {
            let total = PdfDocument::LoadFromFileAsync(&file)?.join()?.PageCount()?;
            return Ok(Reply {
                page: Some(Page {
                    total,
                    ..Page::default()
                }),
                languages: Vec::new(),
                error: None,
            });
        }
        let recognize = mode == "recognize";
        let max = if recognize {
            OcrEngine::MaxImageDimension()?.min(3300)
        } else {
            1500
        };
        let (stream, total): (IRandomAccessStream, u32) = if path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("pdf"))
        {
            pdf_stream(&file, number, max)?
        } else {
            (file.OpenReadAsync()?.join()?.cast()?, 1)
        };
        stream.Seek(0)?;
        let decoder = BitmapDecoder::CreateAsync(&stream)?.join()?;
        let width = decoder.PixelWidth()?;
        let height = decoder.PixelHeight()?;
        let sides = width.max(height);
        let transform = BitmapTransform::new()?;
        if sides > max {
            transform.SetScaledWidth(
                ((u64::from(width) * u64::from(max)) / u64::from(sides)).max(1) as u32,
            )?;
            transform.SetScaledHeight(
                ((u64::from(height) * u64::from(max)) / u64::from(sides)).max(1) as u32,
            )?;
        }
        let bitmap = decoder
            .GetSoftwareBitmapTransformedAsync(
                BitmapPixelFormat::Bgra8,
                BitmapAlphaMode::Premultiplied,
                &transform,
                ExifOrientationMode::RespectExifOrientation,
                ColorManagementMode::DoNotColorManage,
            )?
            .join()?;
        let page = if recognize {
            let ocr = engine(lang)?;
            let gray = SoftwareBitmap::Convert(&bitmap, BitmapPixelFormat::Gray8)?;
            let result = ocr.RecognizeAsync(&gray)?.join()?;
            let lines = result.Lines()?;
            let words = (0..lines.Size()?)
                .map(|index| {
                    lines
                        .GetAt(index)?
                        .Text()
                        .map(|line| line.to_string_lossy())
                })
                .collect::<windows::core::Result<Vec<_>>>()?;
            Page {
                image: None,
                text: words.join("\n"),
                total,
            }
        } else {
            let output = InMemoryRandomAccessStream::new()?;
            let encoder =
                BitmapEncoder::CreateAsync(BitmapEncoder::PngEncoderId()?, &output)?.join()?;
            encoder.SetSoftwareBitmap(&bitmap)?;
            encoder.FlushAsync()?.join()?;
            Page {
                image: Some(png(&output.into())?),
                text: String::new(),
                total,
            }
        };
        Ok(Reply {
            page: Some(page),
            languages: Vec::new(),
            error: None,
        })
    }
}

#[cfg(not(windows))]
mod native {
    use super::*;
    pub(super) fn run(_: &[std::ffi::OsString]) -> Result<Reply> {
        Err("需要 Windows".into())
    }
}
