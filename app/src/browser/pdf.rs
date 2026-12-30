//! PDFs drawn by the app itself, for the systems where the browser has no web view to show them.
//! Pages are drawn as they scroll into view and dropped once they're far from it.

use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use anyhow::anyhow;
use hayro::hayro_interpret::InterpreterSettings;
use hayro::hayro_syntax::{LoadPdfError, Pdf};
use hayro::vello_cpu::color::palette::css::WHITE;
use hayro::{PixmapSettings, RenderCache, RenderSettings};
use pathfinder_color::ColorU;
use pathfinder_geometry::vector::{Vector2F, vec2f};
use warpui::assets::asset_cache::{AssetCache, AssetSource, AsyncAssetId, AsyncAssetType};
use warpui::elements::new_scrollable::{
    NewScrollableElement, ScrollableAppearance, ScrollableAxis, SingleAxisConfig,
};
use warpui::elements::{
    Axis, Container, Fill, Image, List, ListState, NewScrollable, Point, ScrollData,
    ScrollStateHandle, ScrollbarWidth, SelectableElement,
};
use warpui::event::DispatchedEvent;
use warpui::image_cache::CacheOption;
use warpui::units::Pixels;
use warpui::{
    AfterLayoutContext, AppContext, Element, EventContext, LayoutContext, PaintContext,
    SingletonEntity, SizeConstraint,
};

/// How long a page's longest side is drawn, in pixels: twice an A4 page's, so its text stays
/// sharp when it fills the pane.
const PAGE_PIXELS: f32 = 1684.;
/// Pages this far from the last one drawn are dropped.
const KEPT_PAGES: usize = 3;
const PAGE_MAX_WIDTH: f32 = 1000.;
const PAGE_MARGIN: f32 = 12.;

struct PdfPageAsset;
impl AsyncAssetType for PdfPageAsset {}

/// The file a `file://` URL points at, when it's a PDF.
pub fn pdf_path(url: &str) -> Option<PathBuf> {
    let path = url::Url::parse(url)
        .ok()
        .filter(|url| url.scheme() == "file")?
        .to_file_path()
        .ok()?;
    path.extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("pdf"))
        .then_some(path)
}

/// A PDF read from disk.
pub struct PdfDocument {
    id: String,
    pdf: Arc<Pdf>,
    page_sizes: Vec<Vector2F>,
}

impl PdfDocument {
    /// Reads the PDF at `path`, or says why it can't be shown.
    pub fn open(path: &Path) -> Result<Self, String> {
        let bytes =
            std::fs::read(path).map_err(|err| format!("Não deu para ler o arquivo: {err}"))?;
        let pdf = guarded(|| Pdf::new(bytes))
            .unwrap_or(Err(LoadPdfError::Invalid))
            .map_err(|err| match err {
                LoadPdfError::Decryption(_) => "Este PDF é protegido por senha.".to_owned(),
                LoadPdfError::Invalid => "Este arquivo não é um PDF válido.".to_owned(),
            })?;
        let page_sizes: Vec<Vector2F> = pdf
            .pages()
            .iter()
            .map(|page| {
                let (width, height) = page.render_dimensions();
                vec2f(width.max(1.), height.max(1.))
            })
            .collect();
        if page_sizes.is_empty() {
            return Err("Este PDF não tem páginas.".to_owned());
        }
        Ok(Self {
            id: uuid::Uuid::new_v4().to_string(),
            pdf: Arc::new(pdf),
            page_sizes,
        })
    }

    pub fn page_count(&self) -> usize {
        self.page_sizes.len()
    }

    fn page_asset(&self, index: usize) -> AssetSource {
        let pdf = self.pdf.clone();
        let size = self.page_sizes[index];
        let scale = PAGE_PIXELS / size.x().max(size.y());
        AssetSource::Async {
            id: AsyncAssetId::new::<PdfPageAsset>(format!("{}:{index}", self.id)),
            fetch: Arc::new(move || {
                let pdf = pdf.clone();
                Box::pin(blocking::unblock(move || {
                    render_page(&pdf, index, scale).map(Into::into)
                }))
            }),
        }
    }
}

/// A page as a PNG.
fn render_page(pdf: &Pdf, index: usize, scale: f32) -> anyhow::Result<Vec<u8>> {
    guarded(|| {
        let page = pdf
            .pages()
            .get(index)
            .ok_or_else(|| anyhow!("the PDF has no page {index}"))?;
        let pixmap = hayro::render(
            page,
            &RenderCache::new(),
            &InterpreterSettings::default(),
            &RenderSettings::default(),
            &PixmapSettings {
                x_scale: scale,
                y_scale: scale,
                bg_color: WHITE,
            },
        );
        Ok(pixmap.into_png()?)
    })
    .unwrap_or_else(|| Err(anyhow!("drawing page {index} of the PDF panicked")))
}

/// Runs `f`, returning `None` if it panics, which a malformed file could make the PDF parser do.
fn guarded<T>(f: impl FnOnce() -> T) -> Option<T> {
    catch_unwind(AssertUnwindSafe(f)).ok()
}

/// The pages of an open PDF and where they're scrolled to.
pub struct PdfPages {
    document: Rc<PdfDocument>,
    list_state: ListState<()>,
    scroll_state: ScrollStateHandle,
    measured_width: Rc<Cell<f32>>,
    drawn: Rc<RefCell<BTreeSet<usize>>>,
}

impl PdfPages {
    pub fn new(document: PdfDocument) -> Self {
        let document = Rc::new(document);
        let drawn: Rc<RefCell<BTreeSet<usize>>> = Rc::default();
        let list_state = ListState::new({
            let document = document.clone();
            let drawn = drawn.clone();
            move |index, _, app| render_row(&document, &drawn, index, app)
        });
        for _ in 0..document.page_count() {
            list_state.add_item();
        }
        Self {
            document,
            list_state,
            scroll_state: Default::default(),
            measured_width: Rc::default(),
            drawn,
        }
    }

    pub fn render(&self, thumb: ColorU, active_thumb: ColorU) -> Box<dyn Element> {
        NewScrollable::vertical(
            SingleAxisConfig::Manual {
                handle: self.scroll_state.clone(),
                child: PageList {
                    list: List::new(self.list_state.clone()),
                    list_state: self.list_state.clone(),
                    page_count: self.document.page_count(),
                    measured_width: self.measured_width.clone(),
                }
                .finish_scrollable(),
            },
            Fill::Solid(thumb),
            Fill::Solid(active_thumb),
            Fill::None,
        )
        .with_vertical_scrollbar(ScrollableAppearance::new(ScrollbarWidth::Auto, true))
        .finish()
    }

    /// Drops the drawn pages, which are drawn again if shown.
    pub fn release(&self, app: &AppContext) {
        for index in std::mem::take(&mut *self.drawn.borrow_mut()) {
            AssetCache::as_ref(app).evict(&self.document.page_asset(index));
        }
    }
}

fn render_row(
    document: &PdfDocument,
    drawn: &RefCell<BTreeSet<usize>>,
    index: usize,
    app: &AppContext,
) -> Box<dyn Element> {
    let mut drawn = drawn.borrow_mut();
    drawn.insert(index);
    drawn.retain(|page| {
        let is_near = page.abs_diff(index) <= KEPT_PAGES;
        if !is_near {
            AssetCache::as_ref(app).evict(&document.page_asset(*page));
        }
        is_near
    });
    let size = document.page_sizes[index];
    PageRow {
        page: Container::new(
            Image::new(document.page_asset(index), CacheOption::Original)
                .stretch()
                .finish(),
        )
        .with_background_color(ColorU::white())
        .finish(),
        height_ratio: size.y() / size.x(),
        size: None,
        origin: None,
    }
    .finish()
}

/// A page at its own proportions, centered in the row.
struct PageRow {
    page: Box<dyn Element>,
    height_ratio: f32,
    size: Option<Vector2F>,
    origin: Option<Point>,
}

impl Element for PageRow {
    fn layout(
        &mut self,
        constraint: SizeConstraint,
        ctx: &mut LayoutContext,
        app: &AppContext,
    ) -> Vector2F {
        let row_width = constraint.max.x();
        let width = (row_width - 2. * PAGE_MARGIN).clamp(1., PAGE_MAX_WIDTH);
        let page_size = vec2f(width, width * self.height_ratio);
        self.page
            .layout(SizeConstraint::strict(page_size), ctx, app);
        let size = vec2f(row_width, page_size.y() + PAGE_MARGIN);
        self.size = Some(size);
        size
    }

    fn after_layout(&mut self, ctx: &mut AfterLayoutContext, app: &AppContext) {
        self.page.after_layout(ctx, app);
    }

    fn paint(&mut self, origin: Vector2F, ctx: &mut PaintContext, app: &AppContext) {
        self.origin = Some(Point::from_vec2f(origin, ctx.scene.z_index()));
        let page_width = self.page.size().map_or(0., |size| size.x());
        let row_width = self.size.map_or(0., |size| size.x());
        let offset = vec2f((row_width - page_width) / 2., PAGE_MARGIN);
        self.page.paint(origin + offset, ctx, app);
    }

    fn size(&self) -> Option<Vector2F> {
        self.size
    }

    fn origin(&self) -> Option<Point> {
        self.origin
    }

    fn dispatch_event(
        &mut self,
        event: &DispatchedEvent,
        ctx: &mut EventContext,
        app: &AppContext,
    ) -> bool {
        self.page.dispatch_event(event, ctx, app)
    }
}

/// A list that measures its pages again when its width changes, since their heights follow it.
struct PageList {
    list: List<()>,
    list_state: ListState<()>,
    page_count: usize,
    measured_width: Rc<Cell<f32>>,
}

impl Element for PageList {
    fn layout(
        &mut self,
        constraint: SizeConstraint,
        ctx: &mut LayoutContext,
        app: &AppContext,
    ) -> Vector2F {
        let width = constraint.max.x();
        if (self.measured_width.get() - width).abs() > 0.5 {
            self.measured_width.set(width);
            for index in 0..self.page_count {
                self.list_state.invalidate_height_for_index(index);
            }
        }
        self.list.layout(constraint, ctx, app)
    }

    fn after_layout(&mut self, ctx: &mut AfterLayoutContext, app: &AppContext) {
        self.list.after_layout(ctx, app);
    }

    fn paint(&mut self, origin: Vector2F, ctx: &mut PaintContext, app: &AppContext) {
        self.list.paint(origin, ctx, app);
    }

    fn size(&self) -> Option<Vector2F> {
        self.list.size()
    }

    fn origin(&self) -> Option<Point> {
        self.list.origin()
    }

    fn dispatch_event(
        &mut self,
        event: &DispatchedEvent,
        ctx: &mut EventContext,
        app: &AppContext,
    ) -> bool {
        self.list.dispatch_event(event, ctx, app)
    }

    fn as_selectable_element(&self) -> Option<&dyn SelectableElement> {
        self.list.as_selectable_element()
    }
}

impl NewScrollableElement for PageList {
    fn axis(&self) -> ScrollableAxis {
        ScrollableAxis::Vertical
    }

    fn scroll_data(&self, axis: Axis, app: &AppContext) -> Option<ScrollData> {
        NewScrollableElement::scroll_data(&self.list, axis, app)
    }

    fn axis_should_handle_scroll_wheel(&self, axis: Axis) -> bool {
        self.list.axis_should_handle_scroll_wheel(axis)
    }

    fn scroll(&mut self, delta: Pixels, axis: Axis, ctx: &mut EventContext) {
        NewScrollableElement::scroll(&mut self.list, delta, axis, ctx);
    }
}

#[cfg(test)]
#[path = "pdf_tests.rs"]
mod tests;
