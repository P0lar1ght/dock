//! 取回来的字节是什么：能读的文字（解成 UTF-8），还是该存成文件的（PDF、图片、压缩包）。

use encoding_rs::{Encoding, UTF_8};
use reqwest::Url;

/// 看多少字节判断是不是二进制、找网页自己写的编码。
const SNIFF_BYTES: usize = 8 * 1024;

#[derive(Debug, PartialEq, Eq)]
pub enum Body {
    /// `ext`：存成文件时的扩展名。
    Text { text: String, ext: &'static str },
    /// 文字读不出意思的。`what` 是给模型看的一句（`PDF document`）。
    File {
        bytes: Vec<u8>,
        what: String,
        ext: String,
        /// `read_file` 打得开（图片、PDF、pptx）。
        readable: bool,
    },
}

impl Body {
    /// 先看内容开头的标记，再看 `Content-Type`：服务器常把 PDF 标成 `octet-stream`、
    /// 把出错页标成图片。
    pub(crate) fn of(bytes: Vec<u8>, content_type: &str, url: &Url) -> Self {
        let mime = content_type
            .split(';')
            .next()
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase();
        if let Some((what, ext, readable)) = file_kind(&bytes, &mime, content_type, url) {
            return Self::File {
                bytes,
                what,
                ext,
                readable,
            };
        }
        let html = mime.contains("html") || (mime.is_empty() && looks_like_html(&bytes));
        let text = decode(&bytes, content_type);
        if html {
            return Self::Text {
                text: html_to_markdown(&text),
                ext: "md",
            };
        }
        let ext = if mime.ends_with("json") {
            "json"
        } else if mime.ends_with("markdown") {
            "md"
        } else {
            "txt"
        };
        Self::Text { text, ext }
    }
}

/// 是文件就回 `(怎么称呼, 扩展名, read_file 打得开吗)`。`mime` 是 `content_type` 去掉参数的那段。
fn file_kind(
    bytes: &[u8],
    mime: &str,
    content_type: &str,
    url: &Url,
) -> Option<(String, String, bool)> {
    let kind =
        |what: &str, ext: &str, readable| Some((what.to_string(), ext.to_string(), readable));
    if bytes.starts_with(b"%PDF-") {
        return kind("PDF document", "pdf", true);
    }
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return kind("PNG image", "png", true);
    }
    if bytes.starts_with(b"\xff\xd8\xff") {
        return kind("JPEG image", "jpg", true);
    }
    if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        return kind("GIF image", "gif", true);
    }
    if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
        return kind("WebP image", "webp", true);
    }
    let ext = url_ext(url);
    if bytes.starts_with(b"PK\x03\x04") {
        // Office 文件也是 zip：按类型、再按地址分。
        for (word, what, name, readable) in [
            ("presentationml", "PowerPoint file", "pptx", true),
            ("wordprocessingml", "Word file", "docx", false),
            ("spreadsheetml", "Excel file", "xlsx", false),
        ] {
            if mime.contains(word) || ext.as_deref() == Some(name) {
                return kind(what, name, readable);
            }
        }
        return Some((
            "zip archive".into(),
            ext.unwrap_or_else(|| "zip".into()),
            false,
        ));
    }
    // UTF-16 的文字里全是 0 字节：有 BOM 的、响应头写明了的都不算二进制。
    let utf16 = Encoding::for_bom(bytes).is_some()
        || charset(content_type).is_some_and(|encoding| !encoding.is_ascii_compatible());
    let binary = !utf16 && bytes[..bytes.len().min(SNIFF_BYTES)].contains(&0);
    binary.then(|| {
        let what = if mime.is_empty() || mime.starts_with("text/") {
            "binary file".to_string()
        } else {
            format!("binary file ({mime})")
        };
        (what, ext.unwrap_or_else(|| "bin".into()), false)
    })
}

/// 地址最后一段的扩展名（短的、只有字母数字的才算）。
fn url_ext(url: &Url) -> Option<String> {
    let (_, ext) = url.path_segments()?.next_back()?.rsplit_once('.')?;
    ((1..=5).contains(&ext.len()) && ext.chars().all(|c| c.is_ascii_alphanumeric()))
        .then(|| ext.to_ascii_lowercase())
}

fn looks_like_html(bytes: &[u8]) -> bool {
    let head = String::from_utf8_lossy(&bytes[..bytes.len().min(512)]).to_ascii_lowercase();
    head.trim_start().starts_with("<!doctype html") || head.contains("<html")
}

/// 解成 UTF-8。不少中文老站是 GBK，一律当 UTF-8 读出来全是乱码。
///
/// 本来就是合法 UTF-8 的不听声明（标错编码的页面不少，别的编码的文字又几乎不可能恰好合法）；
/// 不是的再看响应头、网页自己写的，都没有就按 UTF-8 尽量读。
fn decode(bytes: &[u8], content_type: &str) -> String {
    if Encoding::for_bom(bytes).is_some() {
        return UTF_8.decode(bytes).0.into_owned();
    }
    let head = &bytes[..bytes.len().min(SNIFF_BYTES)];
    let declared =
        charset(content_type).or_else(|| declared_in_page(&String::from_utf8_lossy(head)));
    // 不兼容 ASCII 的（UTF-16、ISO-2022-JP）看着也像合法 UTF-8，得听声明。
    let utf8 = std::str::from_utf8(bytes).is_ok()
        && declared.is_none_or(|encoding| encoding.is_ascii_compatible());
    let encoding = declared.filter(|_| !utf8).unwrap_or(UTF_8);
    encoding.decode(bytes).0.into_owned()
}

/// 网页在 `<meta>` 或 XML 声明里写的编码。只看这两处：正文里提到 `charset=` 不算。
fn declared_in_page(head: &str) -> Option<&'static Encoding> {
    let lower = head.to_ascii_lowercase();
    ["<?xml", "<meta"].iter().find_map(|tag| {
        lower
            .split(tag)
            .skip(1)
            .find_map(|rest| charset(rest.split('>').next()?))
    })
}

/// `charset=gbk`、`charset="gb2312"`、`encoding="GBK"` 里的那个名字。
fn charset(text: &str) -> Option<&'static Encoding> {
    let lower = text.to_ascii_lowercase();
    ["charset=", "encoding="].iter().find_map(|key| {
        let rest = &lower[lower.find(key)? + key.len()..];
        let label: String = rest
            .trim_start_matches(['"', '\'', ' '])
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || "-_:.".contains(*c))
            .collect();
        Encoding::for_label(label.as_bytes())
    })
}

fn html_to_markdown(html: &str) -> String {
    let converter = htmd::HtmlToMarkdown::builder()
        .skip_tags(vec![
            "script", "style", "noscript", "svg", "iframe", "object", "embed",
        ])
        .build();
    converter.convert(html).unwrap_or_else(|_| html.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn of(bytes: &[u8], content_type: &str, url: &str) -> Body {
        Body::of(bytes.to_vec(), content_type, &Url::parse(url).unwrap())
    }

    fn file(body: &Body) -> (&str, &str, bool) {
        match body {
            Body::File {
                what,
                ext,
                readable,
                ..
            } => (what, ext, *readable),
            Body::Text { text, .. } => panic!("当成文字了：{text}"),
        }
    }

    fn text(body: Body) -> (String, &'static str) {
        match body {
            Body::Text { text, ext } => (text, ext),
            Body::File { what, .. } => panic!("当成文件了：{what}"),
        }
    }

    #[test]
    fn html_to_markdown_strips_script() {
        let md = html_to_markdown("<html><script>alert(1)</script><p>hi</p></html>");
        assert!(md.contains("hi"));
        assert!(!md.contains("alert"));
    }

    /// 内容开头的标记说了算，服务器标错类型也认得。
    #[test]
    fn files_are_told_by_their_content() {
        let pdf = of(
            b"%PDF-1.7\n...",
            "application/octet-stream",
            "https://a.com/x",
        );
        assert_eq!(file(&pdf), ("PDF document", "pdf", true));
        let png = of(b"\x89PNG\r\n\x1a\nabc", "text/html", "https://a.com/x.jpg");
        assert_eq!(file(&png), ("PNG image", "png", true));
        let docx = of(
            b"PK\x03\x04..",
            "application/octet-stream",
            "https://a.com/r.DOCX?v=1",
        );
        assert_eq!(file(&docx), ("Word file", "docx", false));
        let blob = of(b"ab\0cd", "application/x-thing", "https://a.com/f");
        assert_eq!(
            file(&blob),
            ("binary file (application/x-thing)", "bin", false)
        );
        // 出错页标成图片：内容是文字就当文字读。
        let page = of(b"Not found", "image/png", "https://a.com/x.png");
        assert_eq!(text(page), ("Not found".into(), "txt"));
    }

    /// 回归：GBK 网页以前按 UTF-8 读，满屏乱码。编码写在响应头里、写在网页里都认。
    #[test]
    fn pages_in_other_encodings_are_readable() {
        let (gbk, ..) =
            encoding_rs::GBK.encode("<html><meta charset=\"gb2312\"><p>中文网页</p></html>");
        for content_type in ["text/html", "text/html; charset=GBK"] {
            let (md, ext) = text(of(&gbk, content_type, "https://a.com/"));
            assert!(md.contains("中文网页"), "{content_type}: {md}");
            assert_eq!(ext, "md");
        }
        // 没有 BOM、只在响应头里写了 UTF-16：里面的 0 字节不是二进制。
        for (content_type, order) in [
            (
                "text/plain; charset=utf-16le",
                u16::to_le_bytes as fn(u16) -> [u8; 2],
            ),
            ("text/html; charset=UTF-16BE", u16::to_be_bytes),
        ] {
            let bytes: Vec<u8> = "plain 你好".encode_utf16().flat_map(order).collect();
            let (got, _) = text(of(&bytes, content_type, "https://a.com/"));
            assert_eq!(got.trim(), "plain 你好", "{content_type}");
        }
        // 标错的：内容是 UTF-8、头里写 GBK。正文里提到 charset 的也不算声明。
        for content_type in ["text/html; charset=gbk", "text/html"] {
            let page = "<p>用 charset=gbk 的老站</p>";
            assert!(text(of(page.as_bytes(), content_type, "https://a.com/"))
                .0
                .contains("老站"));
        }
        let utf16: Vec<u8> = [0xff, 0xfe]
            .into_iter()
            .chain("你好".encode_utf16().flat_map(u16::to_le_bytes))
            .collect();
        assert_eq!(text(of(&utf16, "text/plain", "https://a.com/")).0, "你好");
        assert_eq!(
            text(of(
                "{\"a\":\"中\"}".as_bytes(),
                "application/json",
                "https://a.com/"
            )),
            ("{\"a\":\"中\"}".into(), "json")
        );
    }
}
