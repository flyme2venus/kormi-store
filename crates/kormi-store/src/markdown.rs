//! Reusable Markdown view built on the vendored `winc-preview` (parser, image/SVG decoding) and
//! `winc-typeset` (block → laid items).
//!
//! [`MarkdownView`] is placed inside a `ui.custom_area(tag, Sizing::FILL, view.total_height())`
//! that lives in an outer CPUI scroll area, so the whole page (README included) scrolls as one.
//! Layout needs a `cpui_render::Frame` to measure text, so it runs inside [`MarkdownView::draw`]
//! (from `App::paint`) and is cached by content width, base font size and colors. The view also
//! keeps the page height up to date: `App::paint` reads [`MarkdownView::total_height`] after
//! drawing and wakes the app when the custom area must be resized.
//!
//! Images are never loaded or decoded on the UI thread: layout records missing images as
//! placeholders and queues load requests; [`MarkdownView::poll_images`] hands them to
//! [`ImageService`], and finished pictures/pixels come back through [`MarkdownView::on_image_loaded`]
//! and [`MarkdownView::on_image_rendered`].

use std::collections::{HashMap, HashSet, VecDeque};
use std::hash::Hash;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use cpui_render::{Color, Font, FontKind, Frame, Rect, Stroke};
use winc_preview::markdown::{Block, IMAGE_MARK, Inline, Markdown, parse, slug};
use winc_syntax::TokenKind;
use winc_typeset::{
    Colors, Cx, Env, ImageSlot, Item, LaidBlock, Memo, Out, margins, memo_key, shift,
};

use crate::images::{ImageService, markdown_cache_path};
use crate::theme::MarkdownTheme;

/// Horizontal padding around the prose column (logical pixels).
pub const PAD_X: f32 = 24.0;
/// Space above the first block (logical pixels).
pub const PAD_TOP: f32 = 12.0;
/// Space below the last block (logical pixels).
pub const PAD_BOTTOM: f32 = 20.0;
/// Maximum width of the prose column (logical pixels).
const MAX_PROSE_WIDTH: f32 = 760.0;
/// Minimum width the prose column may shrink to in a narrow window (logical pixels).
const MIN_PROSE_WIDTH: f32 = 160.0;
/// Placeholder size for images until the real picture is loaded (logical pixels).
const PLACEHOLDER_IMAGE: (u32, u32) = (480, 160);

/// Prose width for an area `area_width` wide with `pad_x` horizontal padding on each side.
fn prose_width_for(area_width: f32, pad_x: f32) -> f32 {
    (area_width - 2.0 * pad_x).clamp(MIN_PROSE_WIDTH, MAX_PROSE_WIDTH)
}

/// Left edge of the prose column, centered in the area.
fn prose_left(rect: Rect, width: f32) -> f32 {
    rect.x + (rect.w - width).max(0.0) / 2.0
}

/// Percent-encodes characters that are not allowed in a URL path segment.
fn encode_segment(segment: &str) -> String {
    let mut out = String::with_capacity(segment.len());
    for b in segment.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            other => out.push_str(&format!("%{other:02X}")),
        }
    }
    out
}

/// Maps Markdown image URLs and links to local cache paths / web URLs.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ImageResolver {
    /// Directory holding downloaded README images (`<store>/cache/images`).
    pub cache_dir: PathBuf,
    /// Directory local relative paths are resolved against (tests, bundled docs).
    pub local_base: Option<PathBuf>,
    /// Raw-content base URL for relative image paths (e.g. `https://raw.githubusercontent.com/o/r/main`).
    pub raw_base: Option<String>,
    /// Web base URL for relative links (e.g. `https://github.com/o/r/blob/main`).
    pub web_base: Option<String>,
}

impl ImageResolver {
    /// Resolver rooted at a local directory (used by tests and standalone documents).
    #[cfg(test)]
    pub fn local(base: impl Into<PathBuf>, cache_dir: impl Into<PathBuf>) -> Self {
        ImageResolver {
            cache_dir: cache_dir.into(),
            local_base: Some(base.into()),
            raw_base: None,
            web_base: None,
        }
    }

    /// Resolver for a repository README.
    pub fn for_repo(cache_dir: impl Into<PathBuf>, raw_base: Option<String>, web_base: Option<String>) -> Self {
        ImageResolver {
            cache_dir: cache_dir.into(),
            local_base: None,
            raw_base,
            web_base,
        }
    }

    /// Resolves a Markdown image URL to a local path, or `None` when the image cannot be shown
    /// (empty, `data:` or fragment-only URLs).
    pub fn resolve_image(&self, url: &str) -> Option<PathBuf> {
        let url = url.trim();
        if url.is_empty() || url.starts_with("data:") || url.starts_with('#') {
            return None;
        }
        if url.starts_with("http://") || url.starts_with("https://") {
            return Some(markdown_cache_path(&self.cache_dir, url));
        }
        if let Some(rest) = url.strip_prefix("//") {
            return Some(markdown_cache_path(&self.cache_dir, &format!("https://{rest}")));
        }
        let clean = url.split(['#', '?']).next().unwrap_or(url);
        let clean = clean.trim_start_matches("./");
        if clean.is_empty() {
            return None;
        }
        if let Some(raw) = self.raw_base.as_deref().map(str::trim).filter(|r| !r.is_empty()) {
            let encoded: Vec<String> = clean.split('/').filter(|s| !s.is_empty()).map(encode_segment).collect();
            let full = format!("{}/{}", raw.trim_end_matches('/'), encoded.join("/"));
            return Some(markdown_cache_path(&self.cache_dir, &full));
        }
        let base = self.local_base.as_ref()?;
        let path = Path::new(clean);
        Some(if path.is_absolute() { path.to_path_buf() } else { base.join(path) })
    }

    /// The absolute URL a relative image URL downloads from (through `raw_base`), or the URL
    /// itself when it is already absolute. Local paths are returned unchanged.
    pub fn download_url(&self, url: &str) -> String {
        let url = url.trim();
        let lower = url.to_ascii_lowercase();
        if lower.starts_with("http://") || lower.starts_with("https://") {
            return url.to_string();
        }
        if let Some(rest) = url.strip_prefix("//") {
            return format!("https://{rest}");
        }
        let clean = url.split(['#', '?']).next().unwrap_or(url).trim_start_matches("./");
        if let Some(raw) = self.raw_base.as_deref().map(str::trim).filter(|r| !r.is_empty()) {
            if clean.is_empty() {
                return url.to_string();
            }
            let encoded: Vec<String> = clean.split('/').filter(|s| !s.is_empty()).map(encode_segment).collect();
            return format!("{}/{}", raw.trim_end_matches('/'), encoded.join("/"));
        }
        url.to_string()
    }

    /// Resolves a clicked Markdown link to an absolute http(s) URL.
    pub fn resolve_link(&self, url: &str) -> Option<String> {
        let url = url.trim();
        if url.is_empty() || url.starts_with("mailto:") {
            return None;
        }
        let lower = url.to_ascii_lowercase();
        if lower.starts_with("http://") || lower.starts_with("https://") {
            return Some(url.to_string());
        }
        if let Some(rest) = url.strip_prefix("//") {
            return Some(format!("https://{rest}"));
        }
        let web = self.web_base.as_deref().map(str::trim).filter(|w| !w.is_empty())?;
        if url.starts_with('#') {
            let base = web.split('#').next().unwrap_or(web);
            return Some(format!("{}{}", base.trim_end_matches('/'), url));
        }
        let clean = url.trim_start_matches('/').trim_start_matches("./");
        Some(format!("{}/{}", web.trim_end_matches('/'), clean))
    }
}

/// Everything a laid-out block depends on.
#[derive(Clone, Copy, PartialEq)]
pub struct LayoutKey {
    /// Width available to the blocks (logical pixels).
    pub width: f32,
    /// Base body font size (logical pixels).
    pub base: f32,
    /// Markdown colors.
    pub theme: MarkdownTheme,
}

/// Top-level blocks laid out for one [`LayoutKey`].
pub struct Laid {
    /// Key these blocks were laid out with.
    pub key: LayoutKey,
    /// Laid blocks in document order.
    pub blocks: Vec<LaidBlock>,
    /// Top edge of each block relative to the document start (logical pixels).
    pub tops: Vec<f32>,
    /// Heading anchors in document order: `(base slug, y relative to the document start)`.
    pub anchors: Vec<(String, f32)>,
    /// Height of all blocks without top/bottom padding (logical pixels).
    pub height: f32,
}

/// One heading in the README outline (in document order).
#[derive(Clone, Debug, PartialEq)]
pub struct OutlineEntry {
    /// Heading level (1..=6).
    pub level: u8,
    /// Plain heading text.
    pub title: String,
    /// Unique anchor key (`install`, duplicate headings get `-1`, `-2`, …).
    pub anchor: String,
    /// Offset from the top of the README area (includes top padding, logical pixels).
    pub offset: f32,
}

/// Whether a Markdown link URL is a same-document fragment link (`#…`).
pub fn is_anchor_link(url: &str) -> bool {
    url.trim().starts_with('#')
}

/// Decodes percent escapes in a URL fragment (UTF-8 aware).
fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    let hex = |b: u8| -> Option<u8> {
        match b {
            b'0'..=b'9' => Some(b - b'0'),
            b'a'..=b'f' => Some(b - b'a' + 10),
            b'A'..=b'F' => Some(b - b'A' + 10),
            _ => None,
        }
    };
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (hex(bytes[i + 1]), hex(bytes[i + 2])) {
                out.push(hi * 16 + lo);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Normalizes a fragment link (`#Install%20Steps` → `install steps`) into an anchor key.
/// Returns `None` for non-fragment links or an empty fragment (`#`).
pub fn anchor_fragment(url: &str) -> Option<String> {
    let raw = url.trim().strip_prefix('#')?;
    let decoded = percent_decode(raw);
    let cleaned: String = decoded.trim().chars().flat_map(char::to_lowercase).collect();
    if cleaned.is_empty() { None } else { Some(cleaned) }
}

/// Scroll offset that puts a README heading at `margin` below the scroll viewport's top edge.
/// `heading_window_y` is the heading's y in window coordinates for the current scroll offset.
pub fn anchor_scroll_target(current_scroll: f32, heading_window_y: f32, viewport_top: f32, margin: f32) -> f32 {
    (current_scroll + heading_window_y - viewport_top - margin).max(0.0)
}

/// What clicking a README link should do.
#[derive(Clone, Debug, PartialEq)]
pub enum ReadmeLinkAction {
    /// Jump to a heading anchor in the same document; `offset` is the heading's y relative to
    /// the top of the README area (logical pixels).
    Anchor(f32),
    /// A `#fragment` link whose heading is not in the document.
    MissingAnchor(String),
    /// An external URL to open in the browser.
    External(String),
    /// Not a link we handle.
    Ignore,
}

/// Routes a clicked README link: `#fragment` links resolve against the view's outline (never the
/// browser), other links go through the resolver.
pub fn resolve_readme_link(view: &MarkdownView, url: &str) -> ReadmeLinkAction {
    let url = url.trim();
    if is_anchor_link(url) {
        return match anchor_fragment(url).and_then(|frag| view.anchor_offset(&frag).map(|off| (frag, off))) {
            Some((_, offset)) => ReadmeLinkAction::Anchor(offset),
            None => ReadmeLinkAction::MissingAnchor(url.to_string()),
        };
    }
    match view.resolver.resolve_link(url) {
        Some(target) => ReadmeLinkAction::External(target),
        None => ReadmeLinkAction::Ignore,
    }
}

/// What clicking a link inside embedded notes (What's New) should do.
#[derive(Clone, Debug, PartialEq)]
pub enum NotesLinkAction {
    /// Open an external URL in the browser.
    Open(String),
    /// In-page `#fragment` links have no outline in embedded notes: show a toast.
    MissingAnchor,
    /// Not a link we handle.
    Ignore,
}

/// Routes a clicked link inside embedded notes: `#fragment` links only report a toast (never the
/// browser); external/relative links go through the view's resolver.
pub fn resolve_notes_link(view: &MarkdownView, url: &str) -> NotesLinkAction {
    if is_anchor_link(url) {
        return NotesLinkAction::MissingAnchor;
    }
    match resolve_readme_link(view, url) {
        ReadmeLinkAction::External(target) => NotesLinkAction::Open(target),
        _ => NotesLinkAction::Ignore,
    }
}

/// Collects `(level, title, base slug)` for every heading in document order.
fn collect_headings(blocks: &[Block], out: &mut Vec<(u8, String, String)>) {
    for block in blocks {
        match block {
            Block::Heading(level, inline) => {
                let title = inline.text.trim().to_string();
                if !title.is_empty() {
                    out.push((*level, title, slug(&inline.text)));
                }
            }
            Block::Quote(_, inner) | Block::Footnote(_, inner) => collect_headings(inner, out),
            Block::List(_, items) => {
                for item in items {
                    collect_headings(&item.blocks, out);
                }
            }
            Block::Details { blocks: inner, .. } => collect_headings(inner, out),
            _ => {}
        }
    }
}

/// Hit rectangles collected while drawing, in window logical pixels (clipped to the viewport).
#[derive(Default)]
pub struct Hits {
    /// Link target rectangles and their URLs.
    pub links: Vec<(Rect, Arc<str>)>,
    /// Task checkbox rectangles and the `[ ]` byte offset in the source.
    pub checks: Vec<(Rect, u32)>,
    /// Fenced code block rectangles and their source text (click to copy).
    pub codes: Vec<(Rect, Arc<str>)>,
    /// Table rectangles.
    pub tables: Vec<Rect>,
    /// Image rectangles and their resolved local paths.
    pub images: Vec<(Rect, PathBuf)>,
}

impl Hits {
    fn clear(&mut self) {
        self.links.clear();
        self.checks.clear();
        self.codes.clear();
        self.tables.clear();
        self.images.clear();
    }

    /// The URL of the link at window point `p`, if any.
    pub fn link_at(&self, p: (f32, f32)) -> Option<&str> {
        self.links.iter().find(|(r, _)| r.contains(p.0, p.1)).map(|(_, url)| &**url)
    }

    /// The source text of the code block at window point `p`, if any.
    pub fn code_at(&self, p: (f32, f32)) -> Option<&str> {
        self.codes.iter().find(|(r, _)| r.contains(p.0, p.1)).map(|(_, text)| &**text)
    }

    /// Whether window point `p` is over a link or a code block.
    pub fn clickable_at(&self, p: (f32, f32)) -> bool {
        self.link_at(p).is_some() || self.code_at(p).is_some()
    }
}

/// A parsed Markdown document plus its layout, image slots and drawing state.
pub struct MarkdownView {
    doc: Markdown,
    memo: Memo,
    images: HashMap<PathBuf, ImageSlot>,
    urls: HashMap<PathBuf, String>,
    load_requested: HashSet<PathBuf>,
    render_requested: HashSet<(PathBuf, (u32, u32))>,
    failed_sizes: HashSet<(PathBuf, (u32, u32))>,
    toggled: HashSet<u64>,
    laid: Option<Laid>,
    images_dirty: bool,
    /// Headings collected from the parsed document (`(level, title, base slug)`).
    headings: Vec<(u8, String, String)>,
    /// Heading outline built during the latest layout (empty before the first layout).
    outline: Vec<OutlineEntry>,
    /// URL resolver (cache dir + optional repository bases).
    pub resolver: ImageResolver,
    /// Hit rectangles from the latest draw, in window logical pixels.
    pub hits: Hits,
    /// Height of the laid-out blocks without page padding (logical pixels).
    pub content_height: f32,
    /// Horizontal padding on each side of the prose column (logical pixels).
    pad_x: f32,
    /// Space above the first block (logical pixels).
    pad_top: f32,
    /// Space below the last block (logical pixels).
    pad_bottom: f32,
    /// Image loads to request (path, original URL); drained by [`MarkdownView::poll_images`].
    needs_load: Vec<(PathBuf, String)>,
    /// Image renders to request `(path, physical size)`; drained by [`MarkdownView::poll_images`].
    needs_render: Vec<(PathBuf, (u32, u32))>,
    /// How many times blocks were laid out (tests only).
    #[cfg(test)]
    layout_count: u32,
}

impl MarkdownView {
    /// Parses `source` into blocks using a local resolver rooted at the bundled `assets` directory.
    #[cfg(test)]
    pub fn new(source: &str) -> Self {
        let base = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("assets");
        let cache = std::env::temp_dir().join("kormi-store-md-test-cache");
        Self::with_resolver(source, ImageResolver::local(base, cache))
    }

    /// Parses `source` into blocks with a custom image resolver; layout happens on first draw.
    pub fn with_resolver(source: &str, resolver: ImageResolver) -> Self {
        Self::with_padding(source, resolver, PAD_X, PAD_TOP, PAD_BOTTOM)
    }

    /// Like [`Self::with_resolver`] but without page padding, for embedding inside a padded
    /// panel (such as the release notes What's New section).
    pub fn with_resolver_inline(source: &str, resolver: ImageResolver) -> Self {
        Self::with_padding(source, resolver, 0.0, 4.0, 4.0)
    }

    fn with_padding(source: &str, resolver: ImageResolver, pad_x: f32, pad_top: f32, pad_bottom: f32) -> Self {
        let doc = parse(source);
        let mut headings = Vec::new();
        collect_headings(&doc.blocks, &mut headings);
        Self {
            doc,
            memo: Memo::default(),
            images: HashMap::new(),
            urls: HashMap::new(),
            load_requested: HashSet::new(),
            render_requested: HashSet::new(),
            failed_sizes: HashSet::new(),
            toggled: HashSet::new(),
            laid: None,
            images_dirty: false,
            headings,
            outline: Vec::new(),
            resolver,
            hits: Hits::default(),
            content_height: 0.0,
            pad_x,
            pad_top,
            pad_bottom,
            needs_load: Vec::new(),
            needs_render: Vec::new(),
            #[cfg(test)]
            layout_count: 0,
        }
    }

    /// Number of times layout ran (initial layout, plus one relayout after resolving image
    /// placeholders, plus any layout after a width/theme change or a loaded image).
    #[cfg(test)]
    pub fn layout_count(&self) -> u32 {
        self.layout_count
    }

    /// Layout key for an area `area_width` logical pixels wide with this view's padding.
    pub fn layout_key(&self, area_width: f32, base: f32, theme: MarkdownTheme) -> LayoutKey {
        LayoutKey { width: prose_width_for(area_width, self.pad_x), base, theme }
    }

    /// Whether [`MarkdownView::layout`] would run for `key` (missing/stale layout or new images).
    pub fn needs_layout(&self, key: LayoutKey) -> bool {
        self.images_dirty || self.laid.as_ref().is_none_or(|laid| laid.key != key)
    }

    /// Total height the custom area should reserve (blocks + padding).
    pub fn total_height(&self) -> f32 {
        if self.content_height <= 0.0 {
            self.pad_top + self.pad_bottom + 24.0
        } else {
            self.content_height + self.pad_top + self.pad_bottom
        }
    }

    /// Heading outline from the latest layout (document order).
    pub fn outline(&self) -> &[OutlineEntry] {
        &self.outline
    }

    /// Offset from the top of the README area to the heading `fragment` (case-insensitive),
    /// or `None` when no heading has that anchor.
    pub fn anchor_offset(&self, fragment: &str) -> Option<f32> {
        let key = fragment.trim().trim_start_matches('#');
        if key.is_empty() {
            return None;
        }
        self.outline
            .iter()
            .find(|entry| entry.anchor.eq_ignore_ascii_case(key))
            .map(|entry| entry.offset)
    }

    /// Builds the outline from the laid anchors and the parsed heading metadata.
    fn rebuild_outline(&mut self, laid: &Laid) {
        let mut by_slug: HashMap<&str, VecDeque<(u8, String)>> = HashMap::new();
        for (level, title, slug_key) in &self.headings {
            by_slug
                .entry(slug_key.as_str())
                .or_default()
                .push_back((*level, title.clone()));
        }
        let mut counts: HashMap<&str, usize> = HashMap::new();
        let mut outline = Vec::with_capacity(laid.anchors.len());
        for (base, doc_y) in &laid.anchors {
            let (level, title) = by_slug
                .get_mut(base.as_str())
                .and_then(|queue| queue.pop_front())
                .unwrap_or_else(|| {
                    let cleaned = base.replace('-', " ").trim().to_string();
                    (2, if cleaned.is_empty() { base.clone() } else { cleaned })
                });
            let n = counts.entry(base.as_str()).or_insert(0);
            let anchor = if *n == 0 { base.clone() } else { format!("{base}-{n}") };
            *n += 1;
            outline.push(OutlineEntry { level, title, anchor, offset: self.pad_top + *doc_y });
        }
        self.outline = outline;
    }

    /// Number of image slots currently tracked.
    #[cfg(test)]
    pub fn image_count(&self) -> usize {
        self.images.len()
    }

    /// Laid-out plain text of the document (tests: ensures Markdown was rendered as rich blocks,
    /// not drawn as raw source).
    #[cfg(test)]
    pub fn rendered_text(&self) -> String {
        self.laid
            .as_ref()
            .map(|laid| laid.blocks.iter().map(|b| &*b.text).collect())
            .unwrap_or_default()
    }

    /// Counts of highlighted items in the latest layout:
    /// `(links, tables, codes, checks, images)`.
    #[cfg(test)]
    pub fn item_counts(&self) -> (usize, usize, usize, usize, usize) {
        let mut counts = (0, 0, 0, 0, 0);
        if let Some(laid) = &self.laid {
            for item in laid.blocks.iter().flat_map(|b| &b.items) {
                match item {
                    Item::Link { .. } => counts.0 += 1,
                    Item::Table { .. } => counts.1 += 1,
                    Item::Code { .. } => counts.2 += 1,
                    Item::Check { .. } => counts.3 += 1,
                    Item::Image { .. } => counts.4 += 1,
                    _ => {}
                }
            }
        }
        counts
    }

    /// Whether this view has an image slot (or a pending URL) for local cache path `path`.
    pub fn knows_image_path(&self, path: &Path) -> bool {
        self.images.contains_key(path) || self.urls.contains_key(path)
    }

    /// Number of decoded pictures still held in memory (tests).
    #[cfg(test)]
    pub fn held_pictures(&self) -> usize {
        self.images
            .values()
            .filter(|slot| matches!(slot, ImageSlot::Ready { picture: Some(_), .. }))
            .count()
    }

    /// Debug counters: `(queued loads, load requests in flight, queued renders, failed sizes)`.
    #[cfg(test)]
    pub fn debug_counts(&self) -> (usize, usize, usize, usize) {
        (self.needs_load.len(), self.load_requested.len(), self.needs_render.len(), self.failed_sizes.len())
    }

    /// Number of rendered pixel buffers held (tests).
    #[cfg(test)]
    pub fn held_pixel_sets(&self) -> usize {
        self.images
            .values()
            .map(|slot| match slot {
                ImageSlot::Ready { pixels, .. } => pixels.len(),
                _ => 0,
            })
            .sum()
    }

    /// Lays out the blocks for `key` if the cached layout is missing, stale, or images changed.
    /// Returns whether layout ran.
    pub fn layout(&mut self, key: LayoutKey, frame: &mut Frame<'_>) -> bool {
        if !self.images_dirty && self.laid.as_ref().is_some_and(|laid| laid.key == key) {
            return false;
        }
        self.images_dirty = false;
        let resolver = self.resolver.clone();
        let mut loads = Vec::new();
        let (mut laid, added) = lay_out(
            &self.doc,
            key,
            frame,
            &mut self.memo,
            &mut self.images,
            &mut self.urls,
            &self.toggled,
            &resolver,
            &mut loads,
        );
        if added > 0 {
            // Placeholder sizes are known now; lay out once more so images take their boxes.
            let (relaid, _) = lay_out(
                &self.doc,
                key,
                frame,
                &mut self.memo,
                &mut self.images,
                &mut self.urls,
                &self.toggled,
                &resolver,
                &mut loads,
            );
            laid = relaid;
        }
        if !loads.is_empty() {
            self.needs_load.extend(loads);
        }
        self.content_height = laid.height;
        self.rebuild_outline(&laid);
        self.laid = Some(laid);
        #[cfg(test)]
        {
            self.layout_count += 1;
        }
        true
    }

    /// Lays out (if needed) and draws the Markdown into `rect` (window logical pixels). The outer
    /// scroll container positions `rect`; drawing is clipped to the window bounds so only visible
    /// blocks cost anything. Returns the total content height (blocks + padding).
    pub fn draw(&mut self, frame: &mut Frame<'_>, rect: Rect, theme: &MarkdownTheme, base: f32) -> f32 {
        self.needs_render.clear();
        let width = prose_width_for(rect.w, self.pad_x);
        let key = LayoutKey { width, base, theme: *theme };
        self.layout(key, frame);

        let visible = rect.intersect(frame.bounds());
        let left = prose_left(rect, width);
        let origin_y = rect.y + self.pad_top;
        let scale = frame.scale();
        let mut hits = std::mem::take(&mut self.hits);
        hits.clear();
        let mut shown: Vec<u32> = Vec::new();

        if visible.w > 0.0 && visible.h > 0.0 {
            if let Some(laid) = &self.laid {
                for (block, &block_top) in laid.blocks.iter().zip(&laid.tops) {
                    let top = origin_y + block_top;
                    if top + block.height < visible.y || top > visible.bottom() {
                        continue;
                    }
                    // Only items intersecting the viewport, in paint order (fills below text).
                    block.visible(visible.y - top, visible.bottom() - top, &mut shown);
                    for &k in &shown {
                        let Some(item) = block.items.get(k as usize) else { continue };
                        draw_item(
                            frame,
                            item,
                            left,
                            top,
                            visible,
                            theme,
                            scale,
                            &self.images,
                            &self.urls,
                            &mut hits,
                            &mut self.needs_render,
                        );
                    }
                }
            }
        }
        self.hits = hits;
        self.total_height()
    }

    /// Hands queued image loads/renders from the last paint to the [`ImageService`]. Call once
    /// per frame from `ui` (never from `paint`).
    pub fn poll_images(&mut self, images: &mut ImageService) {
        let loads: Vec<(PathBuf, String)> = std::mem::take(&mut self.needs_load);
        for (path, url) in loads {
            if self.load_requested.insert(path.clone()) {
                let proxy = images.proxy().map(str::to_string);
                images.request_markdown_load(path, url, proxy);
            }
        }
        let renders: Vec<(PathBuf, (u32, u32))> = std::mem::take(&mut self.needs_render);
        for (path, size) in renders {
            if self.failed_sizes.contains(&(path.clone(), size)) || self.has_pixels(&path, size) {
                continue;
            }
            if !self.render_requested.insert((path.clone(), size)) {
                continue;
            }
            let ready_picture = match self.images.get_mut(&path) {
                Some(ImageSlot::Ready { picture, drawing, pixels, .. }) => {
                    if pixels.iter().any(|px| (px.width, px.height) == size) {
                        None
                    } else if let Some(picture) = picture.as_ref() {
                        drawing.push(size);
                        Some(Arc::clone(picture))
                    } else {
                        None
                    }
                }
                _ => None,
            };
            match ready_picture {
                Some(picture) => images.request_markdown_render(path, picture, size),
                None => {
                    // Either the picture must be re-read from the cache, or the slot is still loading.
                    self.render_requested.remove(&(path.clone(), size));
                    let slot_reloadable = matches!(self.images.get(&path), Some(ImageSlot::Ready { .. }));
                    if slot_reloadable && self.load_requested.insert(path.clone()) {
                        let url = self.urls.get(&path).cloned().unwrap_or_default();
                        let proxy = images.proxy().map(str::to_string);
                        images.request_markdown_load(path, url, proxy);
                    }
                }
            }
        }
    }

    fn has_pixels(&self, path: &Path, size: (u32, u32)) -> bool {
        matches!(
            self.images.get(path),
            Some(ImageSlot::Ready { pixels, .. }) if pixels.iter().any(|px| (px.width, px.height) == size)
        )
    }

    /// Applies a finished image load (`BgMsg::MarkdownLoaded`).
    pub fn on_image_loaded(&mut self, path: &Path, result: Result<Arc<winc_preview::image::Picture>, String>) {
        self.load_requested.remove(path);
        self.images_dirty = true;
        self.failed_sizes.retain(|(p, _)| p != path);
        match result {
            Ok(picture) => {
                let keep_pixels = match self.images.get(path) {
                    Some(ImageSlot::Ready { pixels, width, height, .. })
                        if *width == picture.width && *height == picture.height =>
                    {
                        pixels.clone()
                    }
                    _ => Vec::new(),
                };
                self.images.insert(
                    path.to_path_buf(),
                    ImageSlot::Ready {
                        width: picture.width,
                        height: picture.height,
                        density: picture.density,
                        picture: Some(picture),
                        pixels: keep_pixels,
                        drawing: Vec::new(),
                    },
                );
            }
            Err(_) => {
                self.images.insert(path.to_path_buf(), ImageSlot::Failed);
            }
        }
    }

    /// Applies a finished rasterization (`BgMsg::MarkdownRendered`).
    pub fn on_image_rendered(&mut self, path: &Path, size: (u32, u32), result: Result<Arc<winc_preview::image::Pixels>, String>) {
        self.render_requested.remove(&(path.to_path_buf(), size));
        match result {
            Ok(pixels) => {
                if let Some(ImageSlot::Ready { pixels: cache, drawing, picture, .. }) = self.images.get_mut(path) {
                    drawing.retain(|s| *s != size);
                    cache.retain(|px| (px.width, px.height) != size);
                    cache.insert(0, pixels);
                    cache.truncate(2);
                    // The decoded source is dropped as soon as pixels exist; it is re-read from the
                    // disk cache when the window is resized and another size is needed.
                    *picture = None;
                }
            }
            Err(_) => {
                if let Some(ImageSlot::Ready { drawing, .. }) = self.images.get_mut(path) {
                    drawing.retain(|s| *s != size);
                }
                self.failed_sizes.insert((path.to_path_buf(), size));
            }
        }
    }

    /// Drops decoded pictures and rendered pixels (used while a Details page is off screen).
    /// Image dimensions stay in the slots so the layout does not change; pixels are re-rendered
    /// from the disk cache when the page becomes visible again.
    pub fn release_image_data(&mut self) {
        for slot in self.images.values_mut() {
            if let ImageSlot::Ready { picture, pixels, drawing, .. } = slot {
                *picture = None;
                pixels.clear();
                drawing.clear();
            }
        }
        self.render_requested.clear();
        self.failed_sizes.clear();
        self.needs_render.clear();
    }
}

/// Whether `block` contains state that toggles (a `<details>` section or a mermaid diagram), so
/// repeated identical blocks need distinct toggle ids.
fn has_toggles(block: &Block) -> bool {
    match block {
        Block::Details { .. } => true,
        Block::Code { lang, .. } => lang == "mermaid",
        Block::Quote(_, inner) | Block::Footnote(_, inner) => inner.iter().any(has_toggles),
        Block::List(_, items) => items.iter().any(|item| item.blocks.iter().any(has_toggles)),
        _ => false,
    }
}

/// A placeholder image slot with a fixed aspect ratio, replaced once the real picture loads.
fn placeholder_image() -> ImageSlot {
    let (width, height) = PLACEHOLDER_IMAGE;
    ImageSlot::Ready {
        width,
        height,
        density: 1,
        picture: None,
        pixels: Vec::new(),
        drawing: Vec::new(),
    }
}

/// Lays out every top-level block of `doc` for `key`. Registers placeholder slots for wanted
/// images and queues load requests for newly seen ones; returns how many slots were added.
#[allow(clippy::too_many_arguments)]
fn lay_out(
    doc: &Markdown,
    key: LayoutKey,
    frame: &mut Frame<'_>,
    memo: &mut Memo,
    images: &mut HashMap<PathBuf, ImageSlot>,
    urls: &mut HashMap<PathBuf, String>,
    toggled: &HashSet<u64>,
    resolver: &ImageResolver,
    loads: &mut Vec<(PathBuf, String)>,
) -> (Laid, usize) {
    let theme = &key.theme;
    memo.prepare(memo_key(|h| {
        for v in [key.width, key.base] {
            v.to_bits().hash(h);
        }
        for c in [theme.text, theme.muted, theme.accent, theme.surface] {
            [c.r, c.g, c.b, c.a].map(f32::to_bits).hash(h);
        }
        theme.dark.hash(h);
    }));

    let token = |kind: TokenKind| theme.token(kind);
    let image_path = |url: &str| resolver.resolve_image(url);
    let colors = Colors::new(theme.text, theme.muted, theme.accent, theme.dark);

    let (blocks, tops, anchors, height, wanted) = {
        let mut cx = Cx {
            frame,
            base: key.base,
            prose: FontKind::Ui,
            token: &token,
            surface: theme.surface,
            accent: theme.accent,
            colors,
            dark: theme.dark,
            images,
            image_path: &image_path,
            wanted: Vec::new(),
            memo,
            toggled,
            text: String::new(),
            chars: 0,
            raw: None,
            cell: None,
            preedit: false,
            line_numbers: false,
            code_wrap: true,
            tall: f32::INFINITY,
            repeat: 0,
            toggles: HashMap::new(),
            bleed: (0.0, 0.0),
            heading_number: None,
        };
        let env = Env { color: cx.colors.text, depth: 0 };
        let mut blocks = Vec::with_capacity(doc.blocks.len());
        let mut tops = Vec::with_capacity(doc.blocks.len());
        let mut anchors: Vec<(String, f32)> = Vec::new();
        let (mut y, mut below) = (0.0f32, None::<f32>);
        let mut repeats: HashMap<u64, u32> = HashMap::new();

        for (block, &hash) in doc.blocks.iter().zip(&doc.hashes) {
            let repeat = if has_toggles(block) {
                *repeats.entry(hash).and_modify(|n| *n += 1).or_insert(0)
            } else {
                0
            };
            let laid = lay_block(&mut cx, block, key.width, env, repeat);

            let (margin_top, margin_bottom) = margins(block, key.base, false);
            if let Some(below) = below {
                y += f32::max(below, margin_top);
            }
            for (anchor, local_y) in &laid.anchors {
                anchors.push((anchor.clone(), y + *local_y));
            }
            tops.push(y);
            y += laid.height;
            below = Some(margin_bottom);
            blocks.push(laid);
        }
        cx.memo.sweep(blocks.iter().map(|block| &*block.memo));
        let wanted = std::mem::take(&mut cx.wanted);
        (blocks, tops, anchors, y, wanted)
    };

    let mut added = 0usize;
    for (path, url) in wanted {
        if !images.contains_key(&path) {
            images.insert(path.clone(), placeholder_image());
            // Relative image paths are downloaded through the repository's raw base URL.
            let download = resolver.download_url(&url);
            urls.insert(path.clone(), download.clone());
            added += 1;
            // `poll_images` reserves the path in `load_requested` before requesting the load.
            loads.push((path, download));
        }
    }

    (Laid { key, blocks, tops, anchors, height }, added)
}

/// Lays out one top-level block, mirroring Winc's `lay_block` (no live-editing raw state here).
fn lay_block(cx: &mut Cx<'_, '_>, block: &Block, width: f32, env: Env, repeat: u32) -> LaidBlock {
    let mut out = Out::default();
    cx.text.clear();
    cx.chars = 0;
    cx.toggles.clear();
    cx.repeat = repeat;
    cx.memo.take_touched();
    cx.raw = None;
    cx.cell = None;
    cx.preedit = false;
    cx.heading_number = None;

    let flow = cx.block(block, 0.0, 0.0, width, env, &mut out);

    let mut laid = LaidBlock::new(
        flow.height,
        out.items,
        out.anchors,
        cx.text.as_str().into(),
        cx.chars,
        cx.memo.take_touched(),
    );
    laid.preedit = cx.preedit;
    laid.scrolls = out.scrolls;
    laid.preview = out.preview;
    laid
}

/// Draws one `winc-typeset` item at `(left, top)` (window logical pixels), clipped to `clip`.
#[allow(clippy::too_many_arguments)]
fn draw_item(
    frame: &mut Frame<'_>,
    item: &Item,
    left: f32,
    top: f32,
    clip: Rect,
    theme: &MarkdownTheme,
    scale: f32,
    images: &HashMap<PathBuf, ImageSlot>,
    urls: &HashMap<PathBuf, String>,
    hits: &mut Hits,
    needs_render: &mut Vec<(PathBuf, (u32, u32))>,
) {
    let (y0, y1) = item.span_y();
    if top + y1 < clip.y || top + y0 > clip.bottom() {
        return;
    }
    let at = |r: &Rect| Rect::new(left + r.x, top + r.y, r.w, r.h);
    match item {
        Item::Text { x, baseline, text, font, color, .. } => {
            text.draw(frame, *font, (left + x, top + baseline), *color, clip);
        }
        Item::Fill { rect, color, radius } => {
            frame.rect_clipped(at(rect), *radius, *color, clip);
        }
        Item::Corners { rect, color, radii } => {
            frame.rect_clipped(at(rect), *radii, *color, clip);
        }
        Item::Path { strokes, width, color, .. } => {
            let moved: Vec<Stroke> = strokes.iter().map(|&s| shift(s, left, top)).collect();
            frame.stroke(&moved, *width, *color, clip);
        }
        Item::Polygon { points, color, .. } => {
            let moved: Vec<(f32, f32)> = points.iter().map(|&(x, y)| (x + left, y + top)).collect();
            frame.polygon(&moved, *color, clip);
        }
        Item::Image { rect, path, .. } => {
            let full = at(rect).intersect(clip);
            if full.w <= 0.0 || full.h <= 0.0 {
                return;
            }
            let size = ((rect.w * scale).round().max(1.0) as u32, (rect.h * scale).round().max(1.0) as u32);
            let pixels = match images.get(path) {
                Some(ImageSlot::Ready { pixels, .. }) => pixels.iter().find(|px| (px.width, px.height) == size).cloned(),
                _ => None,
            };
            match pixels {
                Some(px) => {
                    frame.pixels((full.x, full.y), px.width, px.height, &px.rgba, clip);
                }
                None => {
                    draw_image_placeholder(frame, full, path, urls.get(path).map(String::as_str), theme, clip);
                    if matches!(images.get(path), Some(ImageSlot::Ready { .. })) {
                        needs_render.push((path.clone(), size));
                    }
                }
            }
            hits.images.push((full, path.clone()));
        }
        Item::Link { rect, url, .. } => {
            let r = at(rect).intersect(clip);
            if r.w > 0.0 && r.h > 0.0 {
                hits.links.push((r, Arc::clone(url)));
            }
        }
        Item::Check { rect, checked, source } => {
            let r = at(rect);
            draw_check(frame, r, *checked, theme, clip);
            let hit = r.inset(-3.0, -3.0).intersect(clip);
            if hit.w > 0.0 && hit.h > 0.0 {
                hits.checks.push((hit, *source));
            }
        }
        Item::Code { rect, text, .. } => {
            let r = at(rect).intersect(clip);
            if r.w > 0.0 && r.h > 0.0 {
                hits.codes.push((r, Arc::clone(text)));
            }
        }
        Item::Table { rect, .. } => {
            let r = at(rect).intersect(clip);
            if r.w > 0.0 && r.h > 0.0 {
                hits.tables.push(r);
            }
        }
        // Editing-only markers; nothing to draw in a read-only view.
        Item::Spot { .. } => {}
    }
}

/// Placeholder box for an image that is still loading or has no pixels for the current size yet.
fn draw_image_placeholder(
    frame: &mut Frame<'_>,
    full: Rect,
    path: &Path,
    url: Option<&str>,
    theme: &MarkdownTheme,
    clip: Rect,
) {
    frame.rect_clipped(full, 0.0, theme.placeholder_fill(), clip);
    let inner = Rect::new(full.x + 1.0, full.y + 1.0, (full.w - 2.0).max(0.0), (full.h - 2.0).max(0.0));
    let outline = Stroke::rounded_rect(inner, 0.0);
    frame.stroke(&outline, 2.0, theme.placeholder_border(), clip);
    let label = url
        .and_then(|u| u.split(['?', '#']).next())
        .and_then(|u| u.rsplit('/').next())
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| path.file_name().and_then(|n| n.to_str()).map(str::to_string))
        .unwrap_or_else(|| "image".to_string());
    let font = Font::ui(11.0);
    if full.h >= 22.0 {
        let text_w = frame.measure(font, &label);
        if text_w <= full.w - 16.0 {
            let metrics = frame.metrics(font);
            let x = full.x + (full.w - text_w) / 2.0;
            let baseline = full.y + (full.h + metrics.ascent - metrics.descent) / 2.0;
            frame.text(font, (x, baseline), &label, theme.muted, clip);
        }
    }
}

/// Task list checkbox: filled with the accent and a check mark when done, thin outline otherwise.
fn draw_check(frame: &mut Frame<'_>, r: Rect, checked: bool, theme: &MarkdownTheme, clip: Rect) {
    if checked {
        frame.rect_clipped(r, 0.0, theme.accent, clip);
        let (x, y, w, h) = (r.x, r.y, r.w, r.h);
        let mark = [
            Stroke::Line(x + w * 0.26, y + h * 0.52, x + w * 0.43, y + h * 0.69),
            Stroke::Line(x + w * 0.43, y + h * 0.69, x + w * 0.75, y + h * 0.33),
        ];
        frame.stroke(&mark, 1.5, Color::hex(0xffffff), clip);
    } else {
        frame.rect_clipped(r, 0.0, theme.muted.alpha(0.6), clip);
        frame.rect_clipped(r.inset(1.0, 1.0), 0.0, theme.surface, clip);
    }
}

/// Appends `text` to a plain-text preview buffer with a separating space.
fn push_preview_text(out: &mut String, text: &str) {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return;
    }
    if !out.is_empty() {
        out.push(' ');
    }
    out.push_str(trimmed);
}

/// Plain text of one inline run: image marks become their alt text; no Markdown markers remain.
fn inline_preview_text(inline: &Inline) -> String {
    let mut out = String::new();
    let mut images = inline.images.iter();
    for ch in inline.text.chars() {
        if ch == IMAGE_MARK {
            if let Some(image) = images.next() {
                let alt = image.alt.trim();
                if !alt.is_empty() {
                    if !out.is_empty() && !out.ends_with(char::is_whitespace) {
                        out.push(' ');
                    }
                    out.push_str(alt);
                }
            }
        } else {
            out.push(ch);
        }
    }
    out
}

fn collect_preview_blocks(blocks: &[Block], out: &mut String) {
    for block in blocks {
        match block {
            Block::Paragraph(inline) | Block::Heading(_, inline) => {
                let text = inline_preview_text(inline);
                push_preview_text(out, &text);
            }
            Block::Code { text, .. } | Block::Math(text, _) => push_preview_text(out, text),
            Block::Quote(_, inner) | Block::Footnote(_, inner) => collect_preview_blocks(inner, out),
            Block::List(_, items) => {
                for item in items {
                    collect_preview_blocks(&item.blocks, out);
                }
            }
            Block::Table(_, rows, _) => {
                for row in rows {
                    for cell in row {
                        let text = inline_preview_text(cell);
                        push_preview_text(out, &text);
                    }
                }
            }
            Block::Details { summary, blocks, .. } => {
                let text = inline_preview_text(summary);
                push_preview_text(out, &text);
                collect_preview_blocks(blocks, out);
            }
            Block::Rule(_) => {}
        }
    }
}

/// Readable single-line plain-text preview of Markdown `source` with markers removed, capped at
/// `max_chars` characters (an ellipsis is appended when truncated). Used for release-list cards.
pub fn plain_text_preview(source: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let doc = parse(source);
    let mut raw = String::new();
    collect_preview_blocks(&doc.blocks, &mut raw);
    let collapsed = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.chars().count() <= max_chars {
        return collapsed;
    }
    let mut out: String = collapsed.chars().take(max_chars.saturating_sub(1)).collect();
    out.push('\u{2026}');
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use cpui::{App, Context, Offscreen, Theme, Ui};
    use winc_preview::image::{Picture, Pixels, Source};

    fn dark_theme() -> MarkdownTheme {
        MarkdownTheme::from_cpui(&cpui::Theme::dark())
    }

    /// Draws the sample into an offscreen 900x640 frame; layout runs inside `draw`.
    fn draw_sample(view: &mut MarkdownView, theme: &MarkdownTheme) {
        let mut renderer = cpui_render::Renderer::offscreen(900.0, 640.0, 1.0, theme.surface)
            .expect("offscreen renderer with system fonts");
        let mut painted = false;
        renderer.draw(|frame| {
            let rect = Rect::new(0.0, 0.0, 900.0, view.total_height().max(640.0));
            let total = view.draw(frame, rect, theme, 14.0);
            assert!((total - view.total_height()).abs() < 0.01);
            painted = true;
        });
        assert!(painted, "renderer did not paint a frame");
    }

    fn tiny_picture(w: u32, h: u32, color: [u8; 4]) -> Arc<Picture> {
        let mut rgba = Vec::with_capacity((w * h * 4) as usize);
        for _ in 0..w * h {
            rgba.extend_from_slice(&color);
        }
        Arc::new(Picture {
            width: w,
            height: h,
            format: "PNG",
            file_size: rgba.len() as u64,
            source: Source::Raster(Pixels { width: w, height: h, rgba }),
            transparent: false,
            density: 1,
        })
    }

    #[test]
    fn sample_parses_into_blocks() {
        let source = include_str!("../assets/sample.md");
        let doc = parse(source);
        assert!(doc.blocks.len() > 30, "blocks = {}", doc.blocks.len());
        assert_eq!(doc.blocks.len(), doc.hashes.len());
        let has = |f: &dyn Fn(&Block) -> bool| doc.blocks.iter().any(f);
        assert!(has(&|b| matches!(b, Block::Heading(..))));
        assert!(has(&|b| matches!(b, Block::Code { .. })));
        assert!(has(&|b| matches!(b, Block::Quote(Some(_), _))));
        assert!(has(&|b| matches!(b, Block::List(..))));
        assert!(has(&|b| matches!(b, Block::Table(..))));
        assert!(has(&|b| matches!(b, Block::Details { .. })));
        assert!(has(&|b| matches!(b, Block::Rule(_))));
        assert!(has(&|b| matches!(b, Block::Footnote(..))));
    }

    #[test]
    fn sample_lays_out_into_rich_items() {
        let theme = dark_theme();
        let mut view = MarkdownView::new(include_str!("../assets/sample.md"));
        draw_sample(&mut view, &theme);
        assert_eq!(view.layout_count(), 1, "one layout pass (placeholder relayout happens inside it)");

        let laid = view.laid.as_ref().expect("layout ran during draw");
        assert_eq!(laid.blocks.len(), view.doc.blocks.len());
        assert!(laid.height > 2000.0, "height = {}", laid.height);
        assert!(view.total_height() > 2020.0);

        let (mut texts, mut colored_tokens) = (0usize, 0usize);
        let (mut fills, mut links, mut checks) = (0usize, 0usize, 0usize);
        let (mut images, mut codes, mut tables) = (0usize, 0usize, 0usize);
        for item in laid.blocks.iter().flat_map(|b| &b.items) {
            match item {
                Item::Text { color, .. } => {
                    texts += 1;
                    if *color != laid.key.theme.text {
                        colored_tokens += 1;
                    }
                }
                Item::Fill { .. } => fills += 1,
                Item::Link { .. } => links += 1,
                Item::Check { .. } => checks += 1,
                Item::Image { .. } => images += 1,
                Item::Code { .. } => codes += 1,
                Item::Table { .. } => tables += 1,
                _ => {}
            }
        }
        assert!(texts > 100, "text items = {texts}");
        assert!(colored_tokens > 10, "colored text items = {colored_tokens}");
        assert!(fills > 5, "fill items = {fills}");
        assert!(links > 5, "link items = {links}");
        assert_eq!(checks, 3, "task list checkboxes");
        assert!(images >= 3, "image items = {images}");
        assert!(codes >= 2, "code block items = {codes}");
        assert!(tables >= 1, "table items = {tables}");

        // Layout is cached: drawing again with the same key does not relayout.
        let count = view.layout_count();
        draw_sample(&mut view, &theme);
        assert_eq!(view.layout_count(), count, "same key must reuse the cached layout");
        assert!(view.hits.links.len() > 3, "link hits = {}", view.hits.links.len());
        // Missing sample images stay as placeholders and queue loads; poll_images is not called here.
        assert!(!view.needs_load.is_empty(), "missing images queue load requests");
        // Scrolling through the document finds code blocks and tables without relayouting.
        let mut offset = 0.0;
        let (mut saw_code, mut saw_table) = (false, false);
        let mut renderer = cpui_render::Renderer::offscreen(900.0, 640.0, 1.0, theme.surface).unwrap();
        while offset <= view.total_height() {
            renderer.draw(|frame| {
                let rect = Rect::new(0.0, -offset, 900.0, view.total_height());
                view.draw(frame, rect, &theme, 14.0);
            });
            saw_code |= !view.hits.codes.is_empty();
            saw_table |= !view.hits.tables.is_empty();
            if saw_code && saw_table {
                break;
            }
            offset += 200.0;
        }
        assert!(saw_code, "no code block became visible while scrolling");
        assert!(saw_table, "no table became visible while scrolling");
        assert_eq!(view.layout_count(), count, "scrolling must not relayout");
    }

    #[test]
    fn width_change_relays_out_and_hits_respect_layout() {
        let theme = dark_theme();
        let mut view = MarkdownView::new(include_str!("../assets/sample.md"));
        draw_sample(&mut view, &theme);
        let tall = view.content_height;
        assert_eq!(view.layout_count(), 1);

        let key = LayoutKey { width: 320.0, base: 14.0, theme };
        let mut renderer = cpui_render::Renderer::offscreen(500.0, 640.0, 1.0, theme.surface).unwrap();
        renderer.draw(|frame| {
            assert!(view.layout(key, frame));
            assert!(!view.layout(key, frame));
        });
        assert!(view.content_height > tall, "narrow layout: {} vs {tall}", view.content_height);
        assert_eq!(view.layout_count(), 2, "width change relaid out");
    }

    #[test]
    fn resolver_maps_remote_and_relative_images() {
        let cache = Path::new("C:/cache/images");
        let r = ImageResolver::for_repo(
            cache,
            Some("https://raw.githubusercontent.com/acme/app/main/".into()),
            Some("https://github.com/acme/app/blob/main/".into()),
        );
        let remote = "https://user-images.githubusercontent.com/1/pic.png?raw=1";
        let path = r.resolve_image(remote).expect("remote resolves");
        assert_eq!(path, markdown_cache_path(cache, remote));
        assert_eq!(path.parent(), Some(Path::new("C:/cache/images/markdown")));
        assert_eq!(path.extension().and_then(|e| e.to_str()), Some("png"));
        // Same URL resolves to the same cache key; different URLs differ.
        assert_eq!(r.resolve_image(remote), Some(path.clone()));
        assert_ne!(r.resolve_image("https://user-images.githubusercontent.com/2/pic.png"), Some(path));

        // Relative images go through the repository raw base.
        let rel = r.resolve_image("./docs/shot 1.png").unwrap();
        let expected_url = "https://raw.githubusercontent.com/acme/app/main/docs/shot%201.png";
        assert_eq!(rel, markdown_cache_path(cache, expected_url));
        assert_eq!(r.download_url("./docs/shot 1.png"), expected_url);
        assert_eq!(r.download_url(remote), remote);
        assert_eq!(r.download_url("//cdn.example/x.png"), "https://cdn.example/x.png");
        let badge = r.resolve_image("/assets/logo.svg#dark").unwrap();
        assert_eq!(badge, markdown_cache_path(cache, "https://raw.githubusercontent.com/acme/app/main/assets/logo.svg"));
        assert_eq!(r.download_url("/assets/logo.svg#dark"), "https://raw.githubusercontent.com/acme/app/main/assets/logo.svg");
        // Without a raw base, local relative paths stay local.
        let local = ImageResolver::local(Path::new("assets"), cache);
        assert_eq!(local.download_url("img/a.png"), "img/a.png");

        // Unsupported URLs are left to the alt-text fallback.
        assert_eq!(r.resolve_image(""), None);
        assert_eq!(r.resolve_image("#section"), None);
        assert_eq!(r.resolve_image("data:image/png;base64,AAAA"), None);

        // Links: absolute stays, relative resolves against the web base.
        assert_eq!(r.resolve_link("https://example.com/x"), Some("https://example.com/x".into()));
        assert_eq!(r.resolve_link("docs/guide.md"), Some("https://github.com/acme/app/blob/main/docs/guide.md".into()));
        assert_eq!(r.resolve_link("#install"), Some("https://github.com/acme/app/blob/main#install".into()));
        assert_eq!(r.resolve_link("mailto:a@b.c"), None);

        // Local resolver.
        let local = ImageResolver::local(Path::new("assets"), cache);
        assert_eq!(local.resolve_image("img/a.png"), Some(PathBuf::from("assets/img/a.png")));
        assert_eq!(local.resolve_image("https://x.test/a.webp"), Some(markdown_cache_path(cache, "https://x.test/a.webp")));
        assert_eq!(local.resolve_link("other.md"), None);
    }

    #[test]
    fn loaded_images_relayout_and_release_memory() {
        let theme = dark_theme();
        let cache = std::env::temp_dir().join("kormi-store-md-test-cache-2");
        let source = "Intro\n\n![shot](https://example.test/shot.png)\n\nOutro text after the image.\n";
        let resolver = ImageResolver::for_repo(&cache, None, None);
        let mut view = MarkdownView::with_resolver(source, resolver.clone());
        let cache_path = resolver.resolve_image("https://example.test/shot.png").unwrap();

        // A tall canvas so the whole (tall) image is visible and hit rects are not clipped.
        let mut renderer = cpui_render::Renderer::offscreen(800.0, 1400.0, 1.0, theme.surface).unwrap();
        renderer.draw(|frame| {
            let rect = Rect::new(0.0, 0.0, 800.0, view.total_height().max(1200.0));
            view.draw(frame, rect, &theme, 14.0);
        });
        // First layout inserts the placeholder slot and queues the load.
        assert_eq!(view.layout_count(), 1);
        assert_eq!(view.image_count(), 1);
        assert_eq!(view.needs_load.len(), 1);
        assert_eq!(view.needs_load[0].0, cache_path);
        let placeholder_height = view.content_height;
        assert!(view.hits.images.len() == 1, "placeholder is drawn and hit-tested");

        // The load completes with a tall picture: the view relayouts once and draws a placeholder
        // until pixels for the new size are rendered.
        view.on_image_loaded(&cache_path, Ok(tiny_picture(400, 800, [255, 0, 0, 255])));
        assert!(view.images_dirty);
        renderer.draw(|frame| {
            let rect = Rect::new(0.0, 0.0, 800.0, view.total_height().max(1200.0));
            view.draw(frame, rect, &theme, 14.0);
        });
        assert_eq!(view.layout_count(), 2, "new image dimensions trigger one relayout");
        assert!(view.content_height > placeholder_height, "tall image pushes content down");
        let drawn_rect = view.hits.images.first().map(|(r, _)| *r).expect("image hit rect");
        // 400x800 at 1x fits the prose width, so it keeps its natural size.
        assert!((drawn_rect.w - 400.0).abs() < 2.0, "image width = {}", drawn_rect.w);
        assert!((drawn_rect.h - 800.0).abs() < 2.0, "image height = {}", drawn_rect.h);
        let wanted_size = (drawn_rect.w.round() as u32, drawn_rect.h.round() as u32);
        assert!(view.needs_render.contains(&(cache_path.clone(), wanted_size)), "render requested: {:?}", view.needs_render);

        // Rendering finishes: pixels are cached, the decoded picture is released.
        let pixels = Arc::new(Pixels {
            width: wanted_size.0,
            height: wanted_size.1,
            rgba: [0u8, 200, 0, 255].repeat((wanted_size.0 * wanted_size.1) as usize),
        });
        view.on_image_rendered(&cache_path, wanted_size, Ok(pixels));
        assert_eq!(view.held_pixel_sets(), 1);
        assert_eq!(view.held_pictures(), 0, "decoded source dropped once pixels exist");

        // Another frame finds the cached pixels and does not ask for a render again.
        renderer.draw(|frame| {
            let rect = Rect::new(0.0, 0.0, 800.0, view.total_height().max(1200.0));
            view.draw(frame, rect, &theme, 14.0);
        });
        assert!(view.needs_render.is_empty());
        assert_eq!(view.layout_count(), 2, "drawing cached pixels does not relayout");

        // Leaving the screen releases pixels/pictures; the layout height is unchanged.
        let height_before = view.content_height;
        view.release_image_data();
        assert_eq!(view.held_pixel_sets(), 0);
        assert_eq!(view.held_pictures(), 0);
        assert!((view.content_height - height_before).abs() < 0.01);

        // Coming back: drawing again queues a render request (needs the picture again).
        renderer.draw(|frame| {
            let rect = Rect::new(0.0, 0.0, 800.0, view.total_height().max(1200.0));
            view.draw(frame, rect, &theme, 14.0);
        });
        assert_eq!(view.needs_render.len(), 1, "released pixels are re-requested lazily");
    }

    #[test]
    fn failed_image_falls_back_to_alt_text() {
        let theme = dark_theme();
        let cache = std::env::temp_dir().join("kormi-store-md-test-cache-3");
        let source = "Before\n\n![Missing badge](https://example.test/missing.png)\n\nAfter\n";
        let resolver = ImageResolver::for_repo(&cache, None, None);
        let mut view = MarkdownView::with_resolver(source, resolver.clone());
        let cache_path = resolver.resolve_image("https://example.test/missing.png").unwrap();
        let mut renderer = cpui_render::Renderer::offscreen(720.0, 600.0, 1.0, theme.surface).unwrap();
        renderer.draw(|frame| {
            let rect = Rect::new(0.0, 0.0, 720.0, view.total_height().max(600.0));
            view.draw(frame, rect, &theme, 14.0);
        });
        assert_eq!(view.hits.images.len(), 1);
        let h_placeholder = view.content_height;
        view.on_image_loaded(&cache_path, Err("HTTP 404".into()));
        renderer.draw(|frame| {
            let rect = Rect::new(0.0, 0.0, 720.0, view.total_height().max(600.0));
            view.draw(frame, rect, &theme, 14.0);
        });
        assert_eq!(view.layout_count(), 2);
        assert!(view.hits.images.is_empty(), "failed image is replaced by its alt text");
        assert!(view.content_height < h_placeholder);
        // Alt text is part of the laid-out block text.
        let text: String = view.laid.as_ref().unwrap().blocks.iter().map(|b| &*b.text).collect();
        assert!(text.contains("Missing badge"), "alt text present: {text}");
    }

    #[test]
    fn real_pixels_are_painted_by_the_frame() {
        struct Harness {
            view: MarkdownView,
            theme: MarkdownTheme,
        }
        impl App for Harness {
            fn ui(&mut self, ui: &mut Ui<'_>) {
                let h = self.view.total_height().max(200.0);
                ui.custom_area(1, cpui::Sizing::FILL, h);
            }
            fn paint(&mut self, tag: u32, frame: &mut cpui_render::Frame<'_>, rect: Rect) {
                if tag == 1 {
                    self.view.draw(frame, rect, &self.theme, 14.0);
                }
            }
        }
        let cache = std::env::temp_dir().join("kormi-store-md-test-cache-4");
        let source = "![red](https://example.test/red.png)\n\nText after.\n";
        let resolver = ImageResolver::for_repo(&cache, None, None);
        let cache_path = resolver.resolve_image("https://example.test/red.png").unwrap();
        let mut view = MarkdownView::with_resolver(source, resolver);
        let cpui_theme = Theme::light();
        let md_theme = MarkdownTheme::from_cpui(&cpui_theme);
        // Seed the slots directly so the test needs no threads.
        view.on_image_loaded(&cache_path, Ok(tiny_picture(200, 100, [230, 20, 30, 255])));
        view.needs_load.clear();
        let mut app = Harness { view, theme: md_theme };

        let mut target = Offscreen::new(640.0, 480.0, 1.0).expect("offscreen");
        let mut ctx = Context::new(cpui_theme);
        ctx.frame(&mut target, &mut app);
        // First frame lays out with the real dimensions and requests pixels.
        let wanted = app.view.needs_render.clone();
        assert_eq!(wanted.len(), 1, "render requested after layout: {:?}", wanted);
        let size = wanted[0].1;
        let px = Arc::new(Pixels {
            width: size.0,
            height: size.1,
            rgba: [230u8, 20, 30, 255].repeat((size.0 * size.1) as usize),
        });
        app.view.on_image_rendered(&cache_path, size, Ok(px));
        let _ = ctx.frame(&mut target, &mut app);
        let snap = target.snapshot();
        // Snapshot pixels are packed 0xAARRGGBB.
        let reddish = snap
            .pixels
            .iter()
            .filter(|&&p| {
                let (r, g, b) = ((p >> 16) & 0xff, (p >> 8) & 0xff, p & 0xff);
                r > 200 && g < 60 && b < 70
            })
            .count();
        assert!(reddish > 1000, "painted image pixels = {reddish}");
    }

    #[test]
    fn heading_anchors_outline_and_link_routing() {
        let theme = dark_theme();
        let source = "# Top\n\nIntro text.\n\n## Install\n\nRun it.\n\n## Install\n\nAgain.\n\n### Notes & Tips\n\n[go](#install-1) [top](#Top) [encoded](#notes--tips) [missing](#nope) [web](https://example.com/x)\n";
        let cache = std::env::temp_dir().join("kormi-store-md-test-cache-anchors");
        let resolver = ImageResolver::for_repo(&cache, None, Some("https://github.com/acme/app/blob/main".into()));
        let mut view = MarkdownView::with_resolver(source, resolver);
        assert!(view.outline().is_empty(), "outline is built during layout");
        draw_sample(&mut view, &theme);

        let outline = view.outline();
        let anchors: Vec<&str> = outline.iter().map(|e| e.anchor.as_str()).collect();
        assert_eq!(anchors, vec!["top", "install", "install-1", "notes--tips"]);
        assert_eq!(outline[0].level, 1);
        assert_eq!(outline[0].title, "Top");
        assert_eq!(outline[2].title, "Install");
        assert_eq!(outline[3].level, 3);
        assert!(outline[0].offset >= PAD_TOP);
        assert!(outline[1].offset > outline[0].offset);
        assert!(outline[2].offset > outline[1].offset);
        assert!(outline[3].offset > outline[2].offset);
        assert_eq!(view.anchor_offset("install"), Some(outline[1].offset));
        assert_eq!(view.anchor_offset("#Install-1"), Some(outline[2].offset));
        assert_eq!(view.anchor_offset("missing"), None);
        assert_eq!(view.anchor_offset(""), None);

        // Fragment parsing.
        assert!(is_anchor_link("#install"));
        assert!(!is_anchor_link("https://example.com/#install"));
        assert_eq!(anchor_fragment("#Top"), Some("top".into()));
        assert_eq!(anchor_fragment("#notes%20%26%20tips"), Some("notes & tips".into()));
        assert_eq!(anchor_fragment("#"), None);
        assert_eq!(anchor_fragment("install"), None);

        // Link routing: fragments stay in the document, external links open the browser.
        assert_eq!(
            resolve_readme_link(&view, "#install"),
            ReadmeLinkAction::Anchor(outline[1].offset)
        );
        assert_eq!(
            resolve_readme_link(&view, "#Top"),
            ReadmeLinkAction::Anchor(outline[0].offset)
        );
        assert_eq!(
            resolve_readme_link(&view, "#missing"),
            ReadmeLinkAction::MissingAnchor("#missing".into())
        );
        assert_eq!(
            resolve_readme_link(&view, "#"),
            ReadmeLinkAction::MissingAnchor("#".into())
        );
        assert_eq!(
            resolve_readme_link(&view, "https://example.com/x"),
            ReadmeLinkAction::External("https://example.com/x".into())
        );
        assert_eq!(
            resolve_readme_link(&view, "docs/guide.md"),
            ReadmeLinkAction::External("https://github.com/acme/app/blob/main/docs/guide.md".into())
        );
        assert_eq!(resolve_readme_link(&view, "mailto:a@b.c"), ReadmeLinkAction::Ignore);
        assert!(view.hits.links.iter().any(|(_, url)| &**url == "#install-1"));

        // Jump math: heading below the viewport top scrolls down; near the top clamps at 0.
        let target = anchor_scroll_target(500.0, 720.0, 100.0, 12.0);
        assert!((target - 1108.0).abs() < 0.01, "target = {target}");
        assert_eq!(anchor_scroll_target(0.0, 40.0, 100.0, 12.0), 0.0);
        assert_eq!(anchor_scroll_target(100.0, 150.0, 100.0, 12.0), 138.0);
    }

    #[test]
    fn inline_view_uses_compact_padding_for_layout_keys_and_height() {
        let theme = dark_theme();
        let cache = std::env::temp_dir().join("kormi-store-md-test-cache-inline");
        let resolver = ImageResolver::for_repo(&cache, None, None);
        let source = "# Title\n\nShort body.\n";
        let mut page = MarkdownView::with_resolver(source, resolver.clone());
        let mut inline = MarkdownView::with_resolver_inline(source, resolver);

        // Page views keep the README's 24px side padding; inline views use the full panel width.
        assert_eq!(page.layout_key(600.0, 13.5, theme).width, 600.0 - 2.0 * PAD_X);
        assert_eq!(inline.layout_key(600.0, 13.5, theme).width, 600.0);
        assert_eq!(inline.layout_key(2000.0, 13.5, theme).width, MAX_PROSE_WIDTH);
        assert_eq!(inline.layout_key(80.0, 13.5, theme).width, MIN_PROSE_WIDTH);

        let mut renderer = cpui_render::Renderer::offscreen(4.0, 4.0, 1.0, theme.surface).unwrap();
        for view in [&mut page, &mut inline] {
            assert!(view.needs_layout(view.layout_key(600.0, 13.5, theme)));
            let key = view.layout_key(600.0, 13.5, theme);
            renderer.draw(|frame| {
                assert!(view.layout(key, frame));
            });
            assert!(!view.needs_layout(key), "layout is cached after measuring");
            assert_eq!(view.layout_count(), 1);
        }
        // Same blocks, only the vertical/vertical+horizontal page padding differs.
        assert!(inline.total_height() < page.total_height());
        assert!((page.total_height() - inline.total_height() - ((PAD_TOP + PAD_BOTTOM) - 8.0)).abs() < 0.01);
    }

    #[test]
    fn inline_release_notes_layout_is_structured_and_resolves_images() {
        let theme = dark_theme();
        let cache = std::env::temp_dir().join("kormi-store-md-test-cache-notes");
        let raw = "https://raw.githubusercontent.com/acme/app/main";
        let web = "https://github.com/acme/app/blob/main";
        let resolver = ImageResolver::for_repo(&cache, Some(raw.into()), Some(web.into()));
        let source = "# Highlights\n\nSome **bold**, *italic*, ~~old~~ and `inline` text with a [guide](docs/guide.md) and [anchor](#fixes).\n\n- [x] Done task\n- [ ] Open task\n\n## Fixes\n\n```rust\nfn main() {}\n```\n\n| Platform | Status |\n| --- | --- |\n| Windows | Stable |\n\n> [!NOTE]\n> Tip text\n\n![Architecture](docs/arch.svg)\n";
        let mut view = MarkdownView::with_resolver_inline(source, resolver.clone());
        let width = 621.0;
        let key = view.layout_key(width, 13.5, theme);
        let mut renderer = cpui_render::Renderer::offscreen(4.0, 4.0, 1.0, theme.surface).unwrap();
        renderer.draw(|frame| {
            assert!(view.layout(key, frame));
        });
        assert!(!view.needs_layout(key));
        assert!(view.content_height > 150.0, "height = {}", view.content_height);
        let anchors: Vec<&str> = view.outline().iter().map(|e| e.anchor.as_str()).collect();
        assert_eq!(anchors, vec!["highlights", "fixes"]);

        let laid = view.laid.as_ref().expect("laid out");
        let text: String = laid.blocks.iter().map(|b| &*b.text).collect();
        for needle in ["Highlights", "Some bold, italic, old and inline text with a guide and anchor.", "Done task", "Open task", "Fixes", "fn main() {}", "Windows", "Stable", "Tip text"] {
            assert!(text.contains(needle), "missing {needle:?} in laid text: {text}");
        }
        for raw_marker in ["**", "##", "```", "~~", "](", "![", "> [!NOTE]"] {
            assert!(!text.contains(raw_marker), "raw marker {raw_marker:?} visible in laid text");
        }
        assert_eq!(view.image_count(), 1);
        let expected_path = resolver.resolve_image("docs/arch.svg").unwrap();
        assert_eq!(view.needs_load.len(), 1);
        assert_eq!(view.needs_load[0].0, expected_path);
        assert_eq!(view.needs_load[0].1, "https://raw.githubusercontent.com/acme/app/main/docs/arch.svg");

        let (mut links, mut checks, mut codes, mut tables, mut images) = (0, 0, 0, 0, 0);
        for item in laid.blocks.iter().flat_map(|b| &b.items) {
            match item {
                Item::Link { .. } => links += 1,
                Item::Check { .. } => checks += 1,
                Item::Code { .. } => codes += 1,
                Item::Table { .. } => tables += 1,
                Item::Image { .. } => images += 1,
                _ => {}
            }
        }
        assert!(links >= 2, "links = {links}");
        assert_eq!(checks, 2);
        assert_eq!(codes, 1);
        assert_eq!(tables, 1);
        assert_eq!(images, 1);

        // Relative links resolve against the repository web base; fragments are anchor links.
        assert_eq!(
            resolve_readme_link(&view, "docs/guide.md"),
            ReadmeLinkAction::External("https://github.com/acme/app/blob/main/docs/guide.md".into())
        );
        assert!(matches!(resolve_readme_link(&view, "#fixes"), ReadmeLinkAction::Anchor(_)));
        // Embedded notes route links explicitly: anchors only toast, others open externally.
        assert_eq!(resolve_notes_link(&view, "#fixes"), NotesLinkAction::MissingAnchor);
        assert_eq!(resolve_notes_link(&view, "#"), NotesLinkAction::MissingAnchor);
        assert_eq!(
            resolve_notes_link(&view, "docs/guide.md"),
            NotesLinkAction::Open("https://github.com/acme/app/blob/main/docs/guide.md".into())
        );
        assert_eq!(
            resolve_notes_link(&view, "https://example.test/x"),
            NotesLinkAction::Open("https://example.test/x".into())
        );
        assert_eq!(resolve_notes_link(&view, "mailto:a@b.c"), NotesLinkAction::Ignore);
    }

    #[test]
    fn plain_text_preview_strips_markdown_markers() {
        let source = "# Highlights\n\n- **Manga paper**: Day / Night / Nord\n- [x] README *images* load\n\nUse `inline` code and ~~old~~ notes.\n\n![Architecture diagram](docs/arch.svg)\n\n```rust\nfn main() {}\n```\n\n| Platform | Status |\n| --- | --- |\n| Windows | Stable |\n\n> Tip: press Ctrl+F\n\n[Website](https://example.test/focus-clock)\n";
        let preview = plain_text_preview(source, 500);
        for marker in ["**", "##", "`", "](", "![", "```", "> Tip", "| ---"] {
            assert!(!preview.contains(marker), "preview still has {marker:?}: {preview}");
        }
        for needle in [
            "Highlights",
            "Manga paper: Day / Night / Nord",
            "README images load",
            "Use inline code and old notes.",
            "Architecture diagram",
            "fn main() {}",
            "Platform Status Windows Stable",
            "Tip: press Ctrl+F",
            "Website",
        ] {
            assert!(preview.contains(needle), "missing {needle:?} in preview: {preview}");
        }
        let short = plain_text_preview(source, 24);
        assert!(short.chars().count() <= 24, "short = {short:?}");
        assert!(short.ends_with('\u{2026}'), "short = {short:?}");
        assert_eq!(plain_text_preview("![only](x.png)", 10), "only");
        assert_eq!(plain_text_preview("---", 10), "");
        assert_eq!(plain_text_preview("text", 0), "");
    }
}
