//! 预览的解析和光栅化（精简版）：图片解码成像素、SVG 画成像素、Markdown 解析成块。
//!
//! Vendored from Winc's `winc-preview`, pruned to `image`, `svg` and `markdown`; the converters
//! (`docx`, `epub`, `latex`), `table`, `pdf` and `synctex` modules are not included.
//!
//! 只认字节和文本，不知道文档、标签和界面；编辑器决定什么时候预览，界面负责排版和绘制。

// 测试直接在本机的临时目录中准备和检查文件。
#![cfg_attr(test, allow(clippy::disallowed_methods))]

mod convert;
pub mod image;
pub mod markdown;
pub mod svg;
mod xml;
