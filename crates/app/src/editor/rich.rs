//! Edición con formato (WYSIWYG) para los documentos de texto plano: como el Bloc de notas
//! de Windows 11, el texto se ve con letra proporcional, títulos más grandes, viñetas,
//! negrita, cursiva, tachado y vínculos, sin las marcas de Markdown (que siguen en el
//! texto).
//!
//! Las tablas se dibujan como tabla (`TableView`: bordes, cabecera en negrita, el formato de
//! cada celda) y se editan dentro de las celdas: el cursor y la selección se colocan en
//! ellas (`TableView::caret`) y `rich_edit` impide que se rompan las `|`. Su primera línea
//! ocupa el alto de la tabla y las demás no ocupan nada.
//!
//! Igual que el editor de código, el widget solo lee [`EditorState`] y publica
//! [`EditorAction`]. Cada línea del documento es un párrafo de iced (con ajuste de línea)
//! que se guarda en caché mientras su texto no cambie. Las posiciones se traducen entre
//! columnas del texto y bytes del párrafo (las marcas ocultas no ocupan sitio).
//!
//! Una línea con solo una imagen (`![descripción](ruta)`, [`Block::Image`]) muestra la
//! imagen (ajustada al ancho, sin agrandarla) y debajo la descripción como pie: el párrafo
//! de la línea, donde se coloca el cursor, empieza en `text_top`. Un clic en la imagen
//! selecciona su línea entera (se ve con un marco) y arrastrarla la mueve a otro hueco
//! entre líneas (`EditorAction::MoveLine`). Con la imagen seleccionada, el tirador de su
//! esquina inferior derecha cambia su ancho (`EditorAction::ResizeImage`, que lo guarda como
//! `![descripción|300](ruta)`); doble clic en él la deja a su tamaño.
//!
//! Los bloques de código con vallas (`CodeFences`) se ven tal cual, en monoespaciada,
//! sobre un fondo propio y con el resaltado del documento (las gramáticas de Markdown
//! inyectan la del lenguaje del bloque).

use std::ops::Range;
use std::path::{Path, PathBuf};

use iced::advanced::graphics::text::cosmic_text;
use iced::advanced::image::{self as advanced_image, Renderer as _};
use iced::advanced::layout::{self, Layout};
use iced::advanced::renderer::{self, Quad, Renderer as _};
use iced::advanced::text::{self, Paragraph as _, Renderer as _, Span, Text};
use iced::advanced::widget::{Tree, Widget, tree};
use iced::advanced::{Clipboard, InputMethod, Shell, clipboard, input_method, mouse};
use iced::alignment;
use iced::keyboard;
use iced::time::{Duration, Instant};
use iced::window;
use iced::{
    Background, Color, Element, Event, Font, Length, Pixels, Point, Rectangle, Renderer, Size,
    Theme,
};
use lorca_core::{EditorState, Motion};
use lorca_formats::{
    Block, CellAlign, CharStyle, CodeFences, LineMarkup, is_table_row, parse_image, parse_inline,
    parse_line_in, table_alignments, table_cells,
};
use lorca_syntax::{Highlights, StyledSpan};

use super::keymap::{KeyCommand, editing_key, map_key};
use super::palette::EditorColors;
use super::{ClickKind, Decorations, DocView, EditorAction, Metrics, Viewport};

type Paragraph = <Renderer as text::Renderer>::Paragraph;

/// Margen alrededor del texto.
const PADDING: f32 = 24.0;
/// Anchura de la barra de desplazamiento (solo indicador).
const SCROLLBAR: f32 = 8.0;
/// Periodo de parpadeo del cursor.
const BLINK_MILLIS: u128 = 530;
/// Tamaño de los títulos respecto al texto (niveles 1 a 6).
const HEADING_SCALE: [f32; 6] = [2.0, 1.6, 1.35, 1.15, 1.0, 0.9];
/// Altura de línea relativa al tamaño de letra.
const LINE_HEIGHT: f32 = 1.45;
/// Tamaño del pie de las imágenes respecto al texto.
const CAPTION_SCALE: f32 = 0.85;
/// Separación entre una imagen y su pie.
const IMAGE_GAP: f32 = 6.0;
/// Distancia que hay que mover el ratón para empezar a arrastrar una imagen.
const DRAG_THRESHOLD: f32 = 4.0;
/// Anchura máxima de la copia translúcida que sigue al ratón al arrastrar una imagen.
const GHOST_WIDTH: f32 = 200.0;
/// Lado del tirador para cambiar el tamaño de una imagen.
const HANDLE: f32 = 10.0;
/// Ancho mínimo de una imagen al cambiar su tamaño.
const MIN_IMAGE_WIDTH: f32 = 32.0;
/// Margen dentro de las celdas de una tabla.
const CELL_PAD_X: f32 = 8.0;
const CELL_PAD_Y: f32 = 3.0;
/// Separación encima y debajo de una tabla.
const TABLE_GAP: f32 = 6.0;
/// Ancho mínimo de una columna de tabla (márgenes incluidos).
const MIN_COLUMN: f32 = 48.0;

/// Crea el editor con formato de un documento.
pub fn rich_editor<'a, Message>(
    editor: &'a EditorState,
    document: Option<&'a Path>,
    view: &'a DocView,
    focused: bool,
    colors: &'a EditorColors,
    metrics: Metrics,
    on_action: impl Fn(EditorAction) -> Message + 'a,
) -> RichEditor<'a, Message> {
    RichEditor {
        editor,
        document,
        view,
        focused,
        colors,
        metrics,
        highlights: None,
        matches: &[],
        current_match: None,
        marks: &[],
        on_action: Box::new(on_action),
    }
}

impl<'a, Message> RichEditor<'a, Message> {
    /// Resaltado del documento, para colorear los bloques de código.
    pub fn highlights(mut self, highlights: Option<&'a Highlights>) -> Self {
        self.highlights = highlights;
        self
    }

    /// Coincidencias de la búsqueda (la actual, más marcada) y de «Marcar».
    pub fn decorations(mut self, decorations: &Decorations<'a>) -> Self {
        self.matches = decorations.matches;
        self.current_match = decorations.current;
        self.marks = decorations.marks;
        self
    }
}

pub struct RichEditor<'a, Message> {
    editor: &'a EditorState,
    /// Ruta del documento: las imágenes con ruta relativa se buscan junto a él.
    document: Option<&'a Path>,
    view: &'a DocView,
    focused: bool,
    colors: &'a EditorColors,
    metrics: Metrics,
    /// Resaltado del documento (para los bloques de código); puede ir una versión por
    /// detrás.
    highlights: Option<&'a Highlights>,
    /// Coincidencias de la búsqueda y de «Marcar» (como en el editor de código).
    matches: &'a [Range<usize>],
    current_match: Option<usize>,
    marks: &'a [Range<usize>],
    on_action: Box<dyn Fn(EditorAction) -> Message + 'a>,
}

impl<Message> std::fmt::Debug for RichEditor<'_, Message> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RichEditor")
            .field("selection", &self.editor.selection())
            .finish_non_exhaustive()
    }
}

/// Una línea del documento ya maquetada.
struct LineLayout {
    text: String,
    paragraph: Paragraph,
    /// Byte del párrafo para cada columna del texto (una más para el final).
    col_byte: Vec<usize>,
    markup: LineMarkup,
    height: f32,
    /// Imagen de la línea (solo en [`Block::Image`] con la imagen cargada).
    image: Option<LineImage>,
    /// Altura a la que empieza el párrafo dentro de la línea (debajo de la imagen).
    text_top: f32,
    /// Tramos tachados o subrayados (índice del tramo, tachado, color o `None` para el
    /// del texto): iced no dibuja esas líneas al pintar un párrafo.
    lines_on: Vec<(usize, bool, Option<Color>)>,
    /// Línea de un bloque de código: el resaltado con que se maquetó.
    code: Option<Vec<StyledSpan>>,
}

/// Tabla dibujada como tabla (el cursor está fuera de ella).
struct TableView {
    /// Líneas del documento que ocupa (cabecera, separadora y filas).
    lines: Range<usize>,
    /// Ancho de cada columna (con sus márgenes).
    columns: Vec<f32>,
    /// Filas que se ven (todas menos la separadora).
    rows: Vec<TableRowView>,
    /// Alto de la tabla (sin `TABLE_GAP`).
    height: f32,
}

struct TableRowView {
    /// Línea del documento.
    line: usize,
    /// Altura a la que empieza dentro de la tabla.
    top: f32,
    height: f32,
    cells: Vec<TableCell>,
}

struct TableCell {
    layout: LineLayout,
    /// Columna de la línea donde empieza el contenido de la celda.
    start: usize,
    align: CellAlign,
}

impl TableView {
    fn width(&self) -> f32 {
        self.columns.iter().sum()
    }

    /// Posición del contenido de la celda `column` de `row` dentro de la tabla.
    fn cell_origin(&self, row: &TableRowView, column: usize, cell: &TableCell) -> Point {
        let x: f32 = self.columns.iter().take(column).sum();
        let width = self.columns.get(column).copied().unwrap_or(0.0);
        let inner = (width - 2.0 * CELL_PAD_X).max(0.0);
        let used = cell.layout.paragraph.min_bounds().width.min(inner);
        let offset = match cell.align {
            CellAlign::Left => 0.0,
            CellAlign::Center => (inner - used) / 2.0,
            CellAlign::Right => inner - used,
        };
        Point::new(x + CELL_PAD_X + offset, row.top + CELL_PAD_Y)
    }

    /// Cursor (x, y, alto, relativos a la tabla) en la columna `col` de la línea `line`.
    fn caret(&self, line: usize, col: usize) -> Option<(f32, f32, f32)> {
        let row = self.rows.iter().find(|row| row.line == line)?;
        let len = |cell: &TableCell| cell.layout.markup.chars.len();
        let column = row
            .cells
            .iter()
            .position(|cell| cell.start <= col && col <= cell.start + len(cell))
            .or_else(|| row.cells.iter().rposition(|cell| cell.start <= col))
            .unwrap_or(0);
        let cell = row.cells.get(column)?;
        let local = col.saturating_sub(cell.start).min(len(cell));
        let byte = cell.layout.col_byte.get(local).copied().unwrap_or(0);
        let (x, y, height) = caret_in(&cell.layout, byte)?;
        let at = self.cell_origin(row, column, cell);
        Some((at.x + x, at.y + cell.layout.text_top + y, height))
    }

    /// (línea, columna) del documento bajo un punto relativo a la tabla.
    fn hit(&self, point: Point) -> Option<(usize, usize)> {
        let row = self
            .rows
            .iter()
            .rfind(|row| row.top <= point.y)
            .or(self.rows.first())?;
        let mut right = 0.0;
        let column = self
            .columns
            .iter()
            .position(|width| {
                right += width;
                point.x < right
            })
            .unwrap_or(self.columns.len().saturating_sub(1))
            .min(row.cells.len().saturating_sub(1));
        let Some(cell) = row.cells.get(column) else {
            return Some((row.line, 0));
        };
        let at = self.cell_origin(row, column, cell);
        let byte = cell
            .layout
            .paragraph
            .buffer()
            .hit((point.x - at.x).max(0.0), (point.y - at.y).max(0.0))
            .map_or(0, |cursor| cursor.index);
        let col = cell
            .layout
            .col_byte
            .iter()
            .position(|b| *b >= byte)
            .unwrap_or(cell.layout.col_byte.len().saturating_sub(1));
        Some((row.line, cell.start + cell.layout.markup.snap(col, true)))
    }
}

/// Ancho de las columnas: el natural si caben; si no, las estrechas lo conservan y las
/// demás se reparten el resto en proporción.
fn column_widths(natural: &[f32], available: f32) -> Vec<f32> {
    if natural.iter().sum::<f32>() <= available {
        return natural.to_vec();
    }
    let mut fixed = vec![false; natural.len()];
    loop {
        let used: f32 = natural
            .iter()
            .zip(&fixed)
            .filter(|(_, fixed)| **fixed)
            .map(|(width, _)| width)
            .sum();
        let free = (available - used).max(0.0);
        let flexible = fixed.iter().filter(|fixed| !**fixed).count();
        if flexible == 0 {
            return natural.to_vec();
        }
        let share = free / flexible as f32;
        let mut changed = false;
        for (width, fixed) in natural.iter().zip(fixed.iter_mut()) {
            if !*fixed && *width <= share {
                *fixed = true;
                changed = true;
            }
        }
        if !changed {
            let total: f32 = natural
                .iter()
                .zip(&fixed)
                .filter(|(_, fixed)| !**fixed)
                .map(|(width, _)| width)
                .sum();
            return natural
                .iter()
                .zip(&fixed)
                .map(|(width, fixed)| {
                    if *fixed {
                        *width
                    } else {
                        (free * width / total.max(1.0)).max(MIN_COLUMN)
                    }
                })
                .collect();
        }
    }
}

/// Imagen ya cargada de una línea.
struct LineImage {
    /// Mantiene la imagen en la caché del renderizador mientras se usa.
    allocation: advanced_image::Allocation,
    size: Size,
}

/// Imagen pulsada (y quizá arrastrada).
struct ImageDrag {
    line: usize,
    /// Dónde se pulsó y dónde está el ratón (pantalla).
    start: Point,
    position: Point,
    /// Ya se ha movido lo bastante para considerarlo un arrastre.
    moving: bool,
    /// Hueco entre líneas donde caería.
    drop_at: Option<usize>,
}

/// Cambio de tamaño de una imagen con su tirador.
struct ImageResize {
    line: usize,
    /// Dónde se pulsó (pantalla) y el ancho que tenía.
    start: Point,
    start_width: f32,
    /// Ancho mientras se arrastra.
    width: f32,
}

struct State {
    lines: Vec<LineLayout>,
    /// Posición vertical de cada línea (una más: el alto total).
    tops: Vec<f32>,
    /// Versión del documento, anchura y tamaño de letra de la maquetación.
    /// (versión, anchura, tamaño de letra, resaltado) de la maquetación.
    built_for: Option<(u64, f32, f32, usize)>,
    /// Ruta del documento de la maquetación (de ella dependen las imágenes).
    built_path: Option<PathBuf>,
    last_click: Option<mouse::Click>,
    dragging: bool,
    modifiers: keyboard::Modifiers,
    blink_epoch: Instant,
    now: Instant,
    window_focused: bool,
    reported_viewport: Option<Viewport>,
    reported_height: Option<f32>,
    /// Última (versión, cursor) cuya visibilidad se aseguró.
    revealed: Option<(u64, usize)>,
    /// Posición horizontal que mantienen ↑/↓.
    goal_x: Option<f32>,
    /// Rueda acumulada para el zoom (ver `zoom_steps`).
    zoom_pending: f32,
    image_drag: Option<ImageDrag>,
    image_resize: Option<ImageResize>,
    /// Tablas dibujadas como tabla.
    tables: Vec<TableView>,
    /// Cada maquetación de las líneas cambia este número.
    generation: u64,
    /// Generación de la maquetación de `tables`.
    tables_for: Option<u64>,
}

impl Default for State {
    fn default() -> Self {
        let now = Instant::now();
        Self {
            lines: Vec::new(),
            tops: vec![0.0],
            built_for: None,
            built_path: None,
            last_click: None,
            dragging: false,
            modifiers: keyboard::Modifiers::default(),
            blink_epoch: now,
            now,
            window_focused: true,
            reported_viewport: None,
            reported_height: None,
            revealed: None,
            goal_x: None,
            zoom_pending: 0.0,
            image_drag: None,
            image_resize: None,
            tables: Vec::new(),
            generation: 0,
            tables_for: None,
        }
    }
}

impl State {
    fn total_height(&self) -> f32 {
        self.tops.last().copied().unwrap_or(0.0)
    }

    /// Alto que ocupa `line` (las líneas de una tabla dibujada, salvo la primera, nada).
    fn line_height(&self, line: usize) -> f32 {
        match (self.tops.get(line), self.tops.get(line + 1)) {
            (Some(top), Some(bottom)) => bottom - top,
            _ => 0.0,
        }
    }

    /// Tabla dibujada que contiene `line`.
    fn table_of(&self, line: usize) -> Option<&TableView> {
        self.tables.iter().find(|table| table.lines.contains(&line))
    }

    /// Línea que ocupa la altura `y` (relativa al contenido).
    fn line_at(&self, y: f32) -> usize {
        let line = self.tops.partition_point(|top| *top <= y).saturating_sub(1);
        line.min(self.lines.len().saturating_sub(1))
    }

    /// Rectángulo del cursor en la columna `col` de `line` (coordenadas del contenido).
    fn caret(&self, line: usize, col: usize) -> Option<Rectangle> {
        if let Some(table) = self.table_of(line) {
            let top = self.tops.get(table.lines.start).copied()? + TABLE_GAP;
            let (x, y, height) = table.caret(line, col)?;
            return Some(Rectangle {
                x,
                y: top + y,
                width: 2.0,
                height,
            });
        }
        let layout = self.lines.get(line)?;
        let top = self.tops.get(line).copied()?;
        let byte = layout.col_byte.get(col).copied().unwrap_or(0);
        let (x, y, height) = caret_in(layout, byte)?;
        Some(Rectangle {
            x,
            y: top + layout.text_top + y,
            width: 2.0,
            height,
        })
    }

    /// Índice de carácter del documento bajo un punto del contenido.
    fn index_at(&self, editor: &EditorState, point: Point) -> usize {
        let buffer = editor.buffer();
        let line = self.line_at(point.y.max(0.0));
        let Some(layout) = self.lines.get(line) else {
            return buffer.len_chars();
        };
        let top = self.tops.get(line).copied().unwrap_or(0.0);
        if let Some(table) = self.table_of(line) {
            let first = self.tops.get(table.lines.start).copied().unwrap_or(top);
            let local = Point::new(point.x, point.y - first - TABLE_GAP);
            if let Some((line, col)) = table.hit(local) {
                return buffer.line_start(line) + col;
            }
        }
        let text_height = (layout.height - layout.text_top).max(1.0);
        let local_y = (point.y - top - layout.text_top).clamp(0.0, text_height - 1.0);
        let byte = layout
            .paragraph
            .buffer()
            .hit(point.x.max(0.0), local_y)
            .map_or(0, |cursor| cursor.index);
        // La primera columna que cae en ese byte (antes de las marcas que la siguen).
        let col = layout
            .col_byte
            .iter()
            .position(|b| *b >= byte)
            .unwrap_or(layout.col_byte.len().saturating_sub(1));
        let col = layout.markup.snap(col, true);
        buffer.line_start(line) + col
    }

    /// Rectángulo de la imagen de `line` (coordenadas del contenido).
    fn image_rect(&self, line: usize) -> Option<Rectangle> {
        let image = self.lines.get(line)?.image.as_ref()?;
        let top = self.tops.get(line).copied()?;
        Some(Rectangle::new(Point::new(0.0, top), image.size))
    }

    /// Línea cuya casilla de tarea está bajo un punto del contenido.
    fn task_box_at(&self, point: Point) -> Option<usize> {
        let line = self.line_at(point.y.max(0.0));
        let layout = self.lines.get(line)?;
        if !matches!(layout.markup.block, Block::Task(_)) {
            return None;
        }
        let column = layout
            .markup
            .chars
            .iter()
            .position(|style| style.checkbox)?;
        let start = self.caret(line, column)?;
        // Hasta el espacio que sigue a la casilla (las columnas de en medio están ocultas).
        let end = self.caret(line, column + 3)?;
        let rect = Rectangle {
            x: start.x - 3.0,
            y: start.y,
            width: (end.x - start.x).max(start.height * 0.6) + 6.0,
            height: start.height,
        };
        rect.contains(point).then_some(line)
    }

    /// Línea cuya imagen está bajo un punto del contenido.
    fn image_at(&self, point: Point) -> Option<usize> {
        let line = self.line_at(point.y.max(0.0));
        self.image_rect(line)
            .is_some_and(|rect| rect.contains(point))
            .then_some(line)
    }

    /// Hueco entre líneas más cercano a la altura `y` (0 = antes de la primera).
    fn drop_slot(&self, y: f32) -> usize {
        let line = self.line_at(y.max(0.0));
        let top = self.tops.get(line).copied().unwrap_or(0.0);
        let height = self.line_height(line);
        if y < top + height / 2.0 {
            line
        } else {
            (line + 1).min(self.lines.len())
        }
    }

    fn restart_blink(&mut self) {
        self.blink_epoch = Instant::now();
        self.now = self.blink_epoch;
    }

    fn cursor_visible(&self) -> bool {
        let elapsed = self
            .now
            .saturating_duration_since(self.blink_epoch)
            .as_millis();
        (elapsed / BLINK_MILLIS).is_multiple_of(2)
    }
}

/// Posición (x, y relativa a la línea, alto) del cursor en el byte `byte` de un párrafo.
fn caret_in(layout: &LineLayout, byte: usize) -> Option<(f32, f32, f32)> {
    let buffer = layout.paragraph.buffer();
    let mut end_of_run = None;
    let mut last = None;
    for run in buffer.layout_runs() {
        last = Some((run.line_w, run.line_top, run.line_height));
        let Some(first) = run.glyphs.first() else {
            if byte == 0 {
                return Some((0.0, run.line_top, run.line_height));
            }
            continue;
        };
        let end = run.glyphs.iter().map(|g| g.end).max().unwrap_or(first.end);
        if let Some(glyph) = run.glyphs.iter().find(|g| g.start <= byte && byte < g.end) {
            return Some((glyph.x, run.line_top, run.line_height));
        }
        if byte == end && end_of_run.is_none() {
            let right = run.glyphs.iter().map(|g| g.x + g.w).fold(0.0_f32, f32::max);
            end_of_run = Some((right, run.line_top, run.line_height));
        }
    }
    end_of_run.or(last)
}

/// Familia del texto: una concreta por sistema, para que la negrita y la cursiva sean de
/// la misma familia (con «sans-serif» genérico, la negrita caía en otra letra en macOS).
pub const PROSE_FAMILY: iced::font::Family = if cfg!(target_os = "macos") {
    iced::font::Family::Name("Helvetica Neue")
} else if cfg!(windows) {
    iced::font::Family::Name("Segoe UI")
} else {
    iced::font::Family::SansSerif
};

/// Estilo de letra de un carácter según su bloque.
fn font_for(block: Block, style: CharStyle) -> Font {
    if style.code || matches!(block, Block::Raw | Block::Code) {
        return Font::MONOSPACE;
    }
    let bold = style.bold || matches!(block, Block::Heading(_));
    Font {
        weight: if bold {
            iced::font::Weight::Bold
        } else {
            iced::font::Weight::Normal
        },
        style: if style.italic {
            iced::font::Style::Italic
        } else {
            iced::font::Style::Normal
        },
        family: PROSE_FAMILY,
        ..Font::default()
    }
}

/// Tamaño de letra de una línea.
fn size_for(block: Block, base: f32) -> f32 {
    match block {
        Block::Heading(level) => {
            base * HEADING_SCALE
                .get(usize::from(level.saturating_sub(1)))
                .copied()
                .unwrap_or(1.0)
        }
        Block::Raw | Block::Code => base * 0.95,
        _ => base,
    }
}

/// Imagen de una línea [`Block::Image`]: la cargada, o el aviso que se pone en el pie si
/// no se puede mostrar.
fn line_image(
    text: &str,
    document: Option<&Path>,
    renderer: &Renderer,
) -> Result<LineImage, String> {
    let image = parse_image(text).ok_or_else(String::new)?;
    let Some(path) = lorca_workspace::resolve_image(document, &image.target) else {
        return Err(if image.target.contains("://") {
            format!("imagen de internet: {}", image.target)
        } else {
            format!("guarda el documento para ver «{}»", image.target)
        });
    };
    if !path.is_file() {
        return Err(format!("no se encuentra «{}»", image.target));
    }
    let handle = advanced_image::Handle::from_path(path);
    let allocation = renderer
        .load_image(&handle)
        .map_err(|_| format!("no se puede abrir «{}»", image.target))?;
    let size = allocation.size();
    let natural = Size::new(size.width as f32, size.height as f32);
    // Con ancho propio (`|300`) se escala a él, manteniendo la proporción.
    let size = match image.width {
        Some(width) if natural.width > 0.0 => {
            let width = width as f32;
            Size::new(width, natural.height * width / natural.width)
        }
        _ => natural,
    };
    Ok(LineImage { size, allocation })
}

/// Separador invisible sin corte de línea (U+2060). Ver `build_line`.
const WORD_JOINER: char = '\u{2060}';

/// Maqueta una línea para la anchura `width`. `cell`: es el contenido de una celda de tabla
/// (solo estilos en línea; `Some(true)` en la cabecera, todo en negrita).
#[allow(clippy::too_many_arguments)]
fn build_line(
    text: &str,
    code: Option<Vec<StyledSpan>>,
    cell: Option<bool>,
    width: f32,
    base: f32,
    colors: &EditorColors,
    document: Option<&Path>,
    renderer: &Renderer,
) -> LineLayout {
    let mut markup = match cell {
        Some(_) => parse_inline(text),
        None => parse_line_in(text, code.is_some()),
    };
    if cell == Some(true) {
        markup.chars.iter_mut().for_each(|style| style.bold = true);
    }
    let fence = markup.block == Block::Raw && is_fence(text);
    let is_image = markup.block == Block::Image;
    let (image, image_note) = if is_image {
        match line_image(text, document, renderer) {
            Ok(image) => (Some(image), None),
            Err(note) => (None, Some(note)),
        }
    } else {
        (None, None)
    };
    let size = if is_image {
        base * CAPTION_SCALE
    } else {
        size_for(markup.block, base)
    };
    let mut display = String::new();
    let mut col_byte = Vec::with_capacity(markup.chars.len() + 1);
    // Tramos: (inicio en bytes, estilo).
    let mut runs: Vec<(usize, CharStyle)> = Vec::new();
    for (c, style) in text.chars().zip(markup.chars.iter().copied()) {
        col_byte.push(display.len());
        if style.hidden {
            continue;
        }
        let key = CharStyle {
            hidden: false,
            bullet: false,
            checkbox: false,
            ..style
        };
        if runs.last().is_none_or(|(_, last)| *last != key) {
            // cosmic-text 0.15 da a una palabra solo ASCII la letra de su primer tramo
            // («**negrita**sigue» saldría todo en negrita). Un separador invisible que no
            // permite cortar la línea la hace no ASCII y así respeta cada tramo.
            if !c.is_whitespace()
                && display
                    .chars()
                    .next_back()
                    .is_some_and(|p| !p.is_whitespace())
            {
                display.push(WORD_JOINER);
            }
            runs.push((display.len(), key));
        }
        display.push(match (style.bullet, style.checkbox, markup.block) {
            (true, _, _) => '•',
            // Hueco para la casilla, que se dibuja aparte (`draw_task_box`): los símbolos
            // ☐/☑ salen de tamaños distintos según la letra.
            (_, true, _) => '\u{2003}',
            _ => c,
        });
    }
    col_byte.push(display.len());

    let spans: Vec<Span<'static, (), Font>> = runs
        .iter()
        .enumerate()
        .map(|(index, (start, style))| {
            let end = runs.get(index + 1).map_or(display.len(), |(next, _)| *next);
            if fence {
                // Valla del bloque: atenuada.
                return Span::new(display.get(*start..end).unwrap_or_default().to_owned())
                    .font(Font::MONOSPACE)
                    .size(size)
                    .color(colors.line_number);
            }
            let mut span = Span::new(display.get(*start..end).unwrap_or_default().to_owned())
                .font(font_for(markup.block, *style))
                .size(size)
                .strikethrough(style.strike)
                .underline(style.link);
            if markup.block == Block::Task(true) {
                // Tarea hecha: atenuada.
                span = span.color(colors.line_number);
            }
            if is_image {
                span = span.color(colors.line_number).font(Font {
                    style: iced::font::Style::Italic,
                    ..font_for(markup.block, *style)
                });
            } else if style.link {
                span = span.color(colors.bookmark);
            } else if style.code {
                span = span.color(colors.line_number_active);
            }
            span
        })
        .collect();
    // Código: un tramo por trozo resaltado (las columnas son caracteres; aquí no hay
    // marcas ocultas, así que el texto es el mismo).
    let spans = match &code {
        Some(highlighted) => code_spans(text, highlighted, size, colors),
        None => spans,
    };
    // El aviso de una imagen que no se ve va detrás de la descripción (fuera de las
    // columnas del texto: el cursor no entra en él).
    let mut spans = spans;
    if let Some(note) = image_note {
        let gap = if display.is_empty() { "" } else { " — " };
        spans.push(
            Span::new(format!("{gap}🖼 {note}"))
                .size(size)
                .color(colors.line_number)
                .font(font_for(Block::Paragraph, CharStyle::default())),
        );
    }
    let lines_on = runs
        .iter()
        .filter(|_| code.is_none())
        .enumerate()
        .filter(|(_, (_, style))| style.strike || style.link)
        .map(|(index, (_, style))| (index, style.strike, style.link.then_some(colors.bookmark)))
        .collect();
    let paragraph = Paragraph::with_spans(Text {
        content: spans.as_slice(),
        bounds: Size::new(width.max(10.0), f32::INFINITY),
        size: Pixels(size),
        line_height: text::LineHeight::Relative(LINE_HEIGHT),
        font: font_for(markup.block, CharStyle::default()),
        align_x: text::Alignment::Left,
        align_y: alignment::Vertical::Top,
        shaping: text::Shaping::Advanced,
        wrapping: text::Wrapping::WordOrGlyph,
    });
    let min_height = size * LINE_HEIGHT;
    // Un poco de aire debajo de los títulos.
    let extra = if matches!(markup.block, Block::Heading(_)) {
        size * 0.25
    } else {
        0.0
    };
    // La imagen, ajustada al ancho (sin agrandarla) y encima del pie.
    let image = image.map(|image| {
        let scale = (width / image.size.width.max(1.0)).min(1.0);
        LineImage {
            size: Size::new(image.size.width * scale, image.size.height * scale),
            ..image
        }
    });
    let text_top = image
        .as_ref()
        .map_or(0.0, |image| image.size.height + IMAGE_GAP);
    let extra = if is_image { size * 0.5 } else { extra };
    let height = text_top + paragraph.min_bounds().height.max(min_height) + extra;
    LineLayout {
        text: text.to_owned(),
        paragraph,
        col_byte,
        markup,
        height,
        image,
        text_top,
        lines_on,
        code,
    }
}

/// ¿Es `text` una valla de bloque de código (```` ``` ```` o `~~~`)?
fn is_fence(text: &str) -> bool {
    let trimmed = text.trim_start();
    trimmed.starts_with("```") || trimmed.starts_with("~~~")
}

/// Tramos de una línea de código con su resaltado (`highlighted`, columnas de carácter
/// ordenadas y sin solapes).
fn code_spans(
    text: &str,
    highlighted: &[StyledSpan],
    size: f32,
    colors: &EditorColors,
) -> Vec<Span<'static, (), Font>> {
    let chars: Vec<char> = text.chars().collect();
    let piece = |from: usize, to: usize| -> String {
        chars
            .get(from.min(chars.len())..to.min(chars.len()))
            .unwrap_or_default()
            .iter()
            .collect()
    };
    let plain = |from, to| {
        Span::new(piece(from, to))
            .font(Font::MONOSPACE)
            .size(size)
            .color(colors.text)
    };
    let mut spans = Vec::new();
    let mut at = 0;
    for span in highlighted {
        if span.start > at {
            spans.push(plain(at, span.start));
        }
        let style = colors.style(Some(span.kind));
        spans.push(
            Span::new(piece(span.start.max(at), span.end))
                .font(Font {
                    family: Font::MONOSPACE.family,
                    ..style.font
                })
                .size(size)
                .color(style.color.unwrap_or(colors.text)),
        );
        at = at.max(span.end);
    }
    if at < chars.len() || spans.is_empty() {
        spans.push(plain(at, chars.len()));
    }
    spans
}

impl<Message> RichEditor<'_, Message> {
    fn publish(&self, shell: &mut Shell<'_, Message>, action: EditorAction) {
        shell.publish((self.on_action)(action));
    }

    fn text_width(bounds: Rectangle) -> f32 {
        (bounds.width - 2.0 * PADDING - SCROLLBAR).max(10.0)
    }

    /// Rehace la maquetación si cambió el documento, la anchura o la letra. Reaprovecha
    /// las líneas cuyo texto no ha cambiado.
    fn rebuild(&self, state: &mut State, width: f32, renderer: &Renderer) {
        let highlights = self
            .highlights
            .map_or(0, |highlights| std::ptr::from_ref(highlights) as usize);
        let key = (
            self.editor.version(),
            width,
            self.metrics.font_size,
            highlights,
        );
        let same_path = state.built_path.as_deref() == self.document;
        if state.built_for == Some(key) && same_path {
            return;
        }
        let same_metrics = same_path
            && state
                .built_for
                .is_some_and(|(_, w, size, _)| w == width && size == self.metrics.font_size);
        let mut old: std::collections::HashMap<String, Vec<LineLayout>> =
            std::collections::HashMap::new();
        if same_metrics {
            for line in std::mem::take(&mut state.lines) {
                old.entry(line.text.clone()).or_default().push(line);
            }
        }
        let buffer = self.editor.buffer();
        let mut lines = Vec::with_capacity(buffer.len_lines());
        let mut fences = CodeFences::default();
        for line in 0..buffer.len_lines() {
            let text = buffer.line_text(line);
            let code = fences.next_line(&text).then(|| {
                self.highlights
                    .map(|highlights| highlights.line(line).to_vec())
                    .unwrap_or_default()
            });
            let reused = old.get_mut(&text).and_then(|candidates| {
                let index = candidates.iter().position(|l| l.code == code)?;
                Some(candidates.swap_remove(index))
            });
            let layout = reused.unwrap_or_else(|| {
                build_line(
                    &text,
                    code,
                    None,
                    width,
                    self.metrics.font_size,
                    self.colors,
                    self.document,
                    renderer,
                )
            });
            lines.push(layout);
        }
        state.lines = lines;
        state.generation += 1;
        state.built_for = Some(key);
        state.built_path = self.document.map(Path::to_path_buf);
    }

    /// Busca las tablas (filas seguidas con la separadora en la segunda), las maqueta y
    /// recalcula la altura de cada línea.
    fn refresh_tables(&self, state: &mut State, width: f32, renderer: &Renderer) {
        if state.tables_for == Some(state.generation) {
            return;
        }
        // Bloques de filas de tabla seguidas (fuera del código) con su fila separadora.
        let mut blocks = Vec::new();
        let mut line = 0;
        while line < state.lines.len() {
            let is_row = |l: &LineLayout| l.code.is_none() && is_table_row(&l.text);
            if !state.lines.get(line).is_some_and(is_row) {
                line += 1;
                continue;
            }
            let start = line;
            while state.lines.get(line).is_some_and(is_row) {
                line += 1;
            }
            let has_header = state
                .lines
                .get(start + 1)
                .is_some_and(|l| table_alignments(&l.text).is_some());
            if has_header {
                blocks.push(start..line);
            }
        }
        state.tables = blocks
            .into_iter()
            .map(|block| self.build_table(state, block, width, renderer))
            .collect();
        state.tables_for = Some(state.generation);

        let mut tops = Vec::with_capacity(state.lines.len() + 1);
        let mut y = 0.0;
        tops.push(y);
        for (index, line) in state.lines.iter().enumerate() {
            y += match state.tables.iter().find(|t| t.lines.contains(&index)) {
                Some(table) if table.lines.start == index => table.height + 2.0 * TABLE_GAP,
                Some(_) => 0.0,
                None => line.height,
            };
            tops.push(y);
        }
        state.tops = tops;
    }

    /// Maqueta la tabla de las líneas `block` (la segunda es la separadora).
    fn build_table(
        &self,
        state: &State,
        block: Range<usize>,
        width: f32,
        renderer: &Renderer,
    ) -> TableView {
        let text_of = |line: usize| state.lines.get(line).map_or("", |l| l.text.as_str());
        let aligns = table_alignments(text_of(block.start + 1)).unwrap_or_default();
        let header_cells = table_cells(text_of(block.start)).len().max(1);
        let build = |text: &str, bold: bool, width: f32| {
            build_line(
                text,
                None,
                Some(bold),
                width,
                self.metrics.font_size,
                self.colors,
                self.document,
                renderer,
            )
        };
        // Celdas de cada fila (sin la separadora) con su ancho natural.
        let mut rows: Vec<(usize, Vec<TableCell>)> = Vec::new();
        for line in block.clone().filter(|line| *line != block.start + 1) {
            let text = text_of(line);
            let chars: Vec<char> = text.chars().collect();
            let header = line == block.start;
            let mut cells: Vec<TableCell> = table_cells(text)
                .into_iter()
                .take(header_cells)
                .enumerate()
                .map(|(column, range)| {
                    let content: String = chars
                        .get(range.clone())
                        .unwrap_or_default()
                        .iter()
                        .collect();
                    TableCell {
                        layout: build(&content, header, f32::INFINITY),
                        start: range.start,
                        align: aligns.get(column).copied().unwrap_or_default(),
                    }
                })
                .collect();
            // Filas con menos celdas: las que faltan, vacías.
            while cells.len() < header_cells {
                cells.push(TableCell {
                    layout: build("", header, f32::INFINITY),
                    start: chars.len(),
                    align: aligns.get(cells.len()).copied().unwrap_or_default(),
                });
            }
            rows.push((line, cells));
        }
        let natural: Vec<f32> = (0..header_cells)
            .map(|column| {
                let content = rows
                    .iter()
                    .filter_map(|(_, cells)| cells.get(column))
                    .map(|cell| cell.layout.paragraph.min_bounds().width.ceil())
                    .fold(0.0_f32, f32::max);
                (content + 2.0 * CELL_PAD_X).max(MIN_COLUMN)
            })
            .collect();
        let columns = column_widths(&natural, width);
        let mut top = 0.0;
        let rows = rows
            .into_iter()
            .map(|(line, cells)| {
                let header = line == block.start;
                let text = text_of(line);
                let chars: Vec<char> = text.chars().collect();
                let cells: Vec<TableCell> = cells
                    .into_iter()
                    .enumerate()
                    .map(|(column, cell)| {
                        let inner =
                            columns.get(column).copied().unwrap_or(MIN_COLUMN) - 2.0 * CELL_PAD_X;
                        if cell.layout.paragraph.min_bounds().width <= inner + 0.5 {
                            return cell;
                        }
                        // No cabe: se vuelve a maquetar con el ancho de la columna.
                        let content: String = chars
                            .iter()
                            .skip(cell.start)
                            .take(cell.layout.markup.chars.len())
                            .collect();
                        TableCell {
                            layout: build(&content, header, inner.max(10.0)),
                            ..cell
                        }
                    })
                    .collect();
                let height = cells
                    .iter()
                    .map(|cell| cell.layout.height)
                    .fold(0.0_f32, f32::max)
                    + 2.0 * CELL_PAD_Y;
                let row = TableRowView {
                    line,
                    top,
                    height,
                    cells,
                };
                top += height;
                row
            })
            .collect();
        TableView {
            lines: block,
            columns,
            rows,
            height: top,
        }
    }

    /// ¿Está seleccionada entera la línea de imagen `line`?
    fn is_image_selected(&self, state: &State, line: usize) -> bool {
        if state.image_rect(line).is_none() {
            return false;
        }
        let selection = self.editor.selection().range();
        let start = self.editor.buffer().line_start(line);
        let len = state.lines.get(line).map_or(0, |l| l.text.chars().count());
        !selection.is_empty() && selection.start <= start && selection.end >= start + len
    }

    /// Línea de la imagen seleccionada cuyo tirador está bajo un punto del contenido.
    fn handle_at(&self, state: &State, point: Point) -> Option<usize> {
        let line = state.line_at(point.y.max(0.0));
        // El tirador sobresale un poco por debajo de la imagen.
        let candidates = [line, line.saturating_sub(1)];
        candidates.into_iter().find(|&line| {
            self.is_image_selected(state, line)
                && state
                    .image_rect(line)
                    .is_some_and(|rect| handle_rect(rect).expand(3.0).contains(point))
        })
    }

    /// Esquina del contenido en pantalla.
    fn origin(&self, bounds: Rectangle) -> Point {
        Point::new(bounds.x + PADDING, bounds.y + PADDING - self.view.scroll_y)
    }

    /// Cursor principal en coordenadas del contenido.
    fn head_caret(&self, state: &State) -> Option<Rectangle> {
        let head = self.editor.selection().head;
        let position = self.editor.buffer().char_to_position(head);
        state.caret(position.line, position.column)
    }

    /// Destino de mover el cursor `rows` líneas visuales (negativo: arriba).
    fn vertical_target(&self, state: &mut State, step: f32) -> Option<usize> {
        let caret = self.head_caret(state)?;
        let x = *state.goal_x.get_or_insert(caret.x);
        let y = if step < 0.0 {
            caret.y + step
        } else {
            caret.y + caret.height + step - 1.0
        };
        if y < 0.0 {
            return Some(0);
        }
        if y >= state.total_height() {
            return Some(self.editor.buffer().len_chars());
        }
        Some(state.index_at(self.editor, Point::new(x, y)))
    }
}

impl<Message> Widget<Message, Theme, Renderer> for RichEditor<'_, Message> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<State>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(State::default())
    }

    fn size(&self) -> Size<Length> {
        Size::new(Length::Fill, Length::Fill)
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        let state = tree.state.downcast_mut::<State>();
        let width = Self::text_width(Rectangle::new(Point::ORIGIN, limits.max()));
        self.rebuild(state, width, renderer);
        self.refresh_tables(state, width, renderer);
        layout::atomic(limits, Length::Fill, Length::Fill)
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _renderer: &Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        _viewport: &Rectangle,
    ) {
        let state = tree.state.downcast_mut::<State>();
        let bounds = layout.bounds();
        let origin = self.origin(bounds);
        let to_content = |point: Point| Point::new(point.x - origin.x, point.y - origin.y);
        let visible_height = (bounds.height - 2.0 * PADDING).max(0.0);

        match event {
            Event::Window(window::Event::Focused) => {
                state.window_focused = true;
                state.restart_blink();
                shell.request_redraw();
            }
            Event::Window(window::Event::Unfocused) => {
                state.window_focused = false;
                state.dragging = false;
                shell.request_redraw();
            }
            Event::Window(window::Event::RedrawRequested(now)) => {
                state.now = *now;
                let viewport = Viewport {
                    width: Self::text_width(bounds),
                    height: visible_height,
                    cell_width: self.metrics.font_size * 0.6,
                    metrics: self.metrics,
                };
                if state.reported_viewport != Some(viewport) {
                    state.reported_viewport = Some(viewport);
                    self.publish(shell, EditorAction::Viewport(viewport));
                }
                let height = state.total_height();
                if state.reported_height != Some(height) {
                    state.reported_height = Some(height);
                    self.publish(shell, EditorAction::RichHeight(height));
                }
                // Tras mover el cursor o editar, que se vea (con la maquetación nueva).
                let key = (self.editor.version(), self.editor.selection().head);
                if state.revealed != Some(key) {
                    state.revealed = Some(key);
                    if let Some(caret) = self.head_caret(state) {
                        let scroll = self.view.scroll_y;
                        if caret.y < scroll {
                            self.publish(
                                shell,
                                EditorAction::ScrollTo {
                                    x: None,
                                    y: Some(caret.y),
                                },
                            );
                        } else if caret.y + caret.height > scroll + visible_height {
                            let y = caret.y + caret.height - visible_height;
                            self.publish(
                                shell,
                                EditorAction::ScrollTo {
                                    x: None,
                                    y: Some(y),
                                },
                            );
                        }
                        if self.focused {
                            let point =
                                Point::new(origin.x + caret.x, origin.y + caret.y + caret.height);
                            self.publish(shell, EditorAction::CursorPoint(point));
                        }
                    }
                }
                if self.focused && state.window_focused {
                    let elapsed = now.saturating_duration_since(state.blink_epoch).as_millis();
                    let wait = BLINK_MILLIS - elapsed % BLINK_MILLIS;
                    let wait = u64::try_from(wait).unwrap_or(1);
                    shell.request_redraw_at(*now + Duration::from_millis(wait));
                }
                let input: InputMethod<&str> = if self.focused && state.window_focused {
                    let rect = self.head_caret(state).map_or(bounds, |caret| Rectangle {
                        x: origin.x + caret.x,
                        y: origin.y + caret.y,
                        ..caret
                    });
                    InputMethod::Enabled {
                        cursor: rect,
                        purpose: input_method::Purpose::Normal,
                        preedit: None,
                    }
                } else {
                    InputMethod::Disabled
                };
                shell.request_input_method(&input);
            }
            Event::Keyboard(keyboard::Event::ModifiersChanged(modifiers)) => {
                state.modifiers = *modifiers;
            }
            Event::Keyboard(keyboard::Event::KeyPressed {
                key,
                modified_key,
                physical_key,
                modifiers,
                location,
                text,
                ..
            }) if self.focused && !shell.is_event_captured() => {
                state.modifiers = *modifiers;
                let key = editing_key(key, modified_key, *location);
                let line_step = self.metrics.font_size * LINE_HEIGHT * 0.5;
                let Some(command) = map_key(key, *physical_key, *modifiers, text.as_deref(), 1)
                else {
                    return;
                };
                match command {
                    // ↑/↓ y Re Pág/Av Pág se mueven por líneas visuales (con títulos de otro
                    // tamaño, las líneas del texto no sirven).
                    KeyCommand::Edit(EditorAction::Move { motion, extend })
                        if matches!(
                            motion,
                            Motion::Up | Motion::Down | Motion::PageUp(_) | Motion::PageDown(_)
                        ) =>
                    {
                        let step = match motion {
                            Motion::Up => -line_step,
                            Motion::Down => line_step,
                            Motion::PageUp(_) => -visible_height,
                            _ => visible_height,
                        };
                        if let Some(index) = self.vertical_target(state, step) {
                            self.publish(
                                shell,
                                EditorAction::Click {
                                    index,
                                    kind: ClickKind::Single,
                                    extend,
                                },
                            );
                        }
                    }
                    KeyCommand::Edit(EditorAction::CollapseSelection)
                        if self.editor.selection().is_empty()
                            && self.editor.selections().len() == 1 =>
                    {
                        return;
                    }
                    KeyCommand::Edit(action) => {
                        state.goal_x = None;
                        self.publish(shell, action);
                    }
                    KeyCommand::Copy => {
                        let selected = self.editor.selected_texts();
                        if !selected.is_empty() {
                            clipboard.write(clipboard::Kind::Standard, selected.join("\n"));
                        }
                    }
                    KeyCommand::Cut => {
                        let selected = self.editor.selected_texts();
                        if !selected.is_empty() {
                            clipboard.write(clipboard::Kind::Standard, selected.join("\n"));
                            self.publish(shell, EditorAction::DeleteSelection);
                        }
                    }
                    KeyCommand::Paste => {
                        match clipboard.read(clipboard::Kind::Standard) {
                            Some(contents) => self.publish(shell, EditorAction::Paste(contents)),
                            // Sin texto puede haber una imagen (la app lo mira).
                            None => self.publish(shell, EditorAction::PasteImage),
                        }
                    }
                }
                state.restart_blink();
                shell.capture_event();
            }
            Event::InputMethod(input_method::Event::Commit(content))
                if self.focused && !shell.is_event_captured() =>
            {
                self.publish(shell, EditorAction::Insert(content.clone()));
                state.restart_blink();
                shell.capture_event();
            }
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left))
                if cursor.position_over(bounds).is_some_and(|position| {
                    self.handle_at(state, to_content(position)).is_some()
                }) =>
            {
                let Some(position) = cursor.position_over(bounds) else {
                    return;
                };
                let Some(line) = self.handle_at(state, to_content(position)) else {
                    return;
                };
                let click = mouse::Click::new(position, mouse::Button::Left, state.last_click);
                state.last_click = Some(click);
                if click.kind() == mouse::click::Kind::Double {
                    // Doble clic: tamaño original.
                    state.image_resize = None;
                    self.publish(shell, EditorAction::ResizeImage { line, width: None });
                } else if let Some(rect) = state.image_rect(line) {
                    state.image_resize = Some(ImageResize {
                        line,
                        start: position,
                        start_width: rect.width,
                        width: rect.width,
                    });
                }
                shell.capture_event();
            }
            Event::Mouse(mouse::Event::CursorMoved { position })
                if state.image_resize.is_some() =>
            {
                let max = Self::text_width(bounds);
                if let Some(resize) = &mut state.image_resize {
                    resize.width = (resize.start_width + position.x - resize.start.x)
                        .clamp(MIN_IMAGE_WIDTH.min(max), max);
                }
                shell.request_redraw();
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left))
                if state.image_resize.is_some() =>
            {
                if let Some(resize) = state.image_resize.take()
                    && (resize.width - resize.start_width).abs() >= 1.0
                {
                    self.publish(
                        shell,
                        EditorAction::ResizeImage {
                            line: resize.line,
                            width: Some(resize.width.round() as u32),
                        },
                    );
                }
                shell.request_redraw();
            }
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left))
                if cursor
                    .position_over(bounds)
                    .is_some_and(|position| state.task_box_at(to_content(position)).is_some()) =>
            {
                if let Some(line) = cursor
                    .position_over(bounds)
                    .and_then(|position| state.task_box_at(to_content(position)))
                {
                    self.publish(shell, EditorAction::ToggleTask { line });
                }
                shell.capture_event();
            }
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left))
                if cursor
                    .position_over(bounds)
                    .is_some_and(|position| state.image_at(to_content(position)).is_some()) =>
            {
                let Some(position) = cursor.position_over(bounds) else {
                    return;
                };
                let Some(line) = state.image_at(to_content(position)) else {
                    return;
                };
                // La línea entera, salto incluido; el cursor al principio.
                let buffer = self.editor.buffer();
                let start = buffer.line_start(line);
                let end = if line + 1 < buffer.len_lines() {
                    buffer.line_start(line + 1)
                } else {
                    buffer.len_chars()
                };
                self.publish(
                    shell,
                    EditorAction::SelectRange {
                        anchor: end,
                        head: start,
                    },
                );
                state.image_drag = Some(ImageDrag {
                    line,
                    start: position,
                    position,
                    moving: false,
                    drop_at: None,
                });
                state.dragging = false;
                state.goal_x = None;
                state.restart_blink();
                shell.capture_event();
            }
            Event::Mouse(mouse::Event::CursorMoved { position }) if state.image_drag.is_some() => {
                let slot = state.drop_slot(to_content(*position).y);
                if let Some(drag) = &mut state.image_drag {
                    drag.position = *position;
                    if drag.start.distance(*position) > DRAG_THRESHOLD {
                        drag.moving = true;
                    }
                    if drag.moving {
                        drag.drop_at = Some(slot);
                    }
                }
                shell.request_redraw();
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left))
                if state.image_drag.is_some() =>
            {
                if let Some(ImageDrag {
                    line,
                    moving: true,
                    drop_at: Some(to),
                    ..
                }) = state.image_drag.take()
                {
                    self.publish(shell, EditorAction::MoveLine { from: line, to });
                }
                shell.request_redraw();
            }
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                let Some(position) = cursor.position_over(bounds) else {
                    return;
                };
                let click = mouse::Click::new(position, mouse::Button::Left, state.last_click);
                state.last_click = Some(click);
                state.dragging = true;
                state.goal_x = None;
                let kind = match click.kind() {
                    mouse::click::Kind::Single => ClickKind::Single,
                    mouse::click::Kind::Double => ClickKind::Double,
                    mouse::click::Kind::Triple => ClickKind::Triple,
                };
                let extend = kind == ClickKind::Single && state.modifiers.shift();
                let index = state.index_at(self.editor, to_content(position));
                self.publish(
                    shell,
                    EditorAction::Click {
                        index,
                        kind,
                        extend,
                    },
                );
                state.restart_blink();
                shell.capture_event();
            }
            Event::Mouse(mouse::Event::CursorMoved { position }) if state.dragging => {
                let index = state.index_at(self.editor, to_content(*position));
                if index != self.editor.selection().head {
                    self.publish(shell, EditorAction::Drag { index });
                }
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => {
                state.dragging = false;
            }
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Right)) => {
                let Some(position) = cursor.position_over(bounds) else {
                    return;
                };
                let index = state.index_at(self.editor, to_content(position));
                self.publish(shell, EditorAction::ContextMenu { index, position });
                shell.capture_event();
            }
            // ⌘ + rueda (Ctrl fuera de macOS) amplía o reduce la letra.
            Event::Mouse(mouse::Event::WheelScrolled { delta })
                if cursor.is_over(bounds) && state.modifiers.command() =>
            {
                let steps = super::zoom_steps(&mut state.zoom_pending, *delta);
                if steps != 0 {
                    self.publish(shell, EditorAction::Zoom(steps));
                }
                shell.capture_event();
            }
            Event::Mouse(mouse::Event::WheelScrolled { delta }) if cursor.is_over(bounds) => {
                let dy = match delta {
                    mouse::ScrollDelta::Lines { y, .. } => -y * self.metrics.font_size * 3.0,
                    mouse::ScrollDelta::Pixels { y, .. } => -y,
                };
                self.publish(shell, EditorAction::Scroll { dx: 0.0, dy });
                shell.capture_event();
            }
            _ => {}
        }
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut Renderer,
        _theme: &Theme,
        _style: &renderer::Style,
        layout: Layout<'_>,
        _cursor: mouse::Cursor,
        _viewport: &Rectangle,
    ) {
        let state = tree.state.downcast_ref::<State>();
        let bounds = layout.bounds();
        let colors = self.colors;
        fill(renderer, bounds, colors.background);
        let origin = self.origin(bounds);
        let scroll = self.view.scroll_y;
        let first = state.line_at(scroll - PADDING);
        let last = state.line_at(scroll + bounds.height);
        let buffer = self.editor.buffer();
        let selections = self.editor.selections();

        renderer.with_layer(bounds, |renderer| {
            for line in first..=last {
                let (Some(layout), Some(top)) = (state.lines.get(line), state.tops.get(line))
                else {
                    continue;
                };
                let line_start = buffer.line_start(line);
                let line_len = layout.text.chars().count();
                if let Some(table) = state.table_of(line) {
                    if table.lines.start == line {
                        let end = buffer.line_start(table.lines.end - 1)
                            + state
                                .lines
                                .get(table.lines.end - 1)
                                .map_or(0, |l| l.text.chars().count());
                        let touches = |range: &Range<usize>| {
                            !range.is_empty() && range.start <= end && range.end >= line_start
                        };
                        // Coincidencias, marcas y selecciones que tocan la tabla.
                        let current = self.current_match.and_then(|index| self.matches.get(index));
                        let mut ranges: Vec<(Range<usize>, Color)> = Vec::new();
                        for (list, color) in
                            [(self.marks, colors.mark), (self.matches, colors.found)]
                        {
                            ranges.extend(list.iter().filter(|r| touches(r)).map(|range| {
                                let color = if Some(range) == current {
                                    colors.found_current
                                } else {
                                    color
                                };
                                (range.clone(), color)
                            }));
                        }
                        ranges.extend(
                            selections
                                .iter()
                                .map(|selection| selection.range())
                                .filter(|range| touches(range))
                                .map(|range| (range, colors.selection)),
                        );
                        let starts: Vec<usize> = table
                            .rows
                            .iter()
                            .map(|row| buffer.line_start(row.line))
                            .collect();
                        let at = Point::new(origin.x, origin.y + top + TABLE_GAP);
                        draw_table(renderer, table, at, &starts, &ranges, colors, bounds);
                    }
                    continue;
                }
                // Fondo de los bloques de código (contenido y vallas).
                if layout.code.is_some() || is_fence(&layout.text) {
                    fill(
                        renderer,
                        Rectangle {
                            x: origin.x - 8.0,
                            y: origin.y + top,
                            width: Self::text_width(bounds) + 16.0,
                            height: layout.height,
                        },
                        Color {
                            a: 0.06,
                            ..colors.text
                        },
                    );
                }
                let line_end = line_start + line_len;
                // Coincidencias de «Marcar» y de la búsqueda (debajo de la selección).
                let current = self.current_match.and_then(|index| self.matches.get(index));
                for (ranges, color) in [(self.marks, colors.mark), (self.matches, colors.found)] {
                    let first = ranges.partition_point(|range| range.end < line_start);
                    for range in ranges.iter().skip(first) {
                        if range.start > line_end {
                            break;
                        }
                        let color = if Some(range) == current {
                            colors.found_current
                        } else {
                            color
                        };
                        fill_columns(
                            renderer, layout, origin, *top, line_start, range, false, color,
                        );
                    }
                }
                // Selecciones que tocan la línea.
                for selection in selections {
                    let range = selection.range();
                    if range.is_empty() || range.end < line_start || range.start > line_end {
                        continue;
                    }
                    let continues = range.end > line_end;
                    fill_columns(
                        renderer,
                        layout,
                        origin,
                        *top,
                        line_start,
                        &range,
                        continues,
                        colors.selection,
                    );
                }
                let resizing = state.image_resize.as_ref().is_some_and(|r| r.line == line);
                if let Some(image) = layout.image.as_ref().filter(|_| !resizing) {
                    renderer.draw_image(
                        advanced_image::Image::new(image.allocation.handle().clone()),
                        Rectangle::new(Point::new(origin.x, origin.y + top), image.size),
                        bounds,
                    );
                }
                if let Block::Task(done) = layout.markup.block {
                    draw_task_box(renderer, state, line, origin, done, colors, bounds);
                }
                let at = Point::new(origin.x, origin.y + top + layout.text_top);
                draw_paragraph(renderer, layout, at, colors, bounds);
            }

            if self.focused && state.window_focused && state.cursor_visible() {
                for selection in selections {
                    let position = buffer.char_to_position(selection.head);
                    if let Some(caret) = state.caret(position.line, position.column) {
                        fill(
                            renderer,
                            Rectangle {
                                x: (origin.x + caret.x).floor(),
                                y: origin.y + caret.y,
                                ..caret
                            },
                            colors.cursor,
                        );
                    }
                }
            }
        });

        // Marco de la imagen seleccionada y, al arrastrar, la raya del destino y la copia
        // translúcida. En otra capa: dentro de la de antes, las imágenes tapan los quads.
        renderer.with_layer(bounds, |renderer| {
            for line in first..=last {
                let Some(rect) = state.image_rect(line) else {
                    continue;
                };
                let resize = state.image_resize.as_ref().filter(|r| r.line == line);
                if !self.is_image_selected(state, line) && resize.is_none() {
                    continue;
                }
                let mut rect = Rectangle {
                    x: origin.x + rect.x,
                    y: origin.y + rect.y,
                    ..rect
                };
                if let (Some(resize), Some(image)) =
                    (resize, state.lines.get(line).and_then(|l| l.image.as_ref()))
                {
                    // Vista previa del tamaño nuevo, con la misma proporción.
                    rect.height = image.size.height * resize.width / image.size.width.max(1.0);
                    rect.width = resize.width;
                    renderer.draw_image(
                        advanced_image::Image::new(image.allocation.handle().clone()),
                        rect,
                        bounds,
                    );
                }
                outline(renderer, rect, colors.cursor);
                let handle = handle_rect(rect);
                fill(renderer, handle.expand(1.0), colors.background);
                fill(renderer, handle, colors.cursor);
            }
            if let Some(drag) = state.image_drag.as_ref().filter(|drag| drag.moving) {
                if let Some(y) = drag.drop_at.and_then(|slot| state.tops.get(slot)) {
                    fill(
                        renderer,
                        Rectangle {
                            x: origin.x,
                            y: (origin.y + y - 1.0).round(),
                            width: Self::text_width(bounds),
                            height: 2.0,
                        },
                        colors.cursor,
                    );
                }
                if let Some(image) = state.lines.get(drag.line).and_then(|l| l.image.as_ref()) {
                    let scale = (GHOST_WIDTH / image.size.width.max(1.0)).min(1.0);
                    let size = Size::new(image.size.width * scale, image.size.height * scale);
                    renderer.draw_image(
                        advanced_image::Image::new(image.allocation.handle().clone())
                            .opacity(0.5_f32),
                        Rectangle::new(
                            Point::new(drag.position.x + 8.0, drag.position.y + 8.0),
                            size,
                        ),
                        bounds,
                    );
                }
            }
        });

        // Indicador de desplazamiento.
        let total = state.total_height() + 2.0 * PADDING;
        if total > bounds.height && total > 0.0 {
            let length = (bounds.height * bounds.height / total).max(24.0);
            let progress = (scroll / (total - bounds.height).max(1.0)).clamp(0.0, 1.0);
            renderer.with_layer(bounds, |renderer| {
                renderer::Renderer::fill_quad(
                    renderer,
                    Quad {
                        bounds: Rectangle {
                            x: bounds.x + bounds.width - SCROLLBAR + 1.0,
                            y: bounds.y + progress * (bounds.height - length),
                            width: SCROLLBAR - 3.0,
                            height: length,
                        },
                        border: iced::Border {
                            radius: 3.0.into(),
                            ..iced::Border::default()
                        },
                        ..Quad::default()
                    },
                    Background::Color(colors.scrollbar),
                );
            });
        }
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _viewport: &Rectangle,
        _renderer: &Renderer,
    ) -> mouse::Interaction {
        let state = tree.state.downcast_ref::<State>();
        if state.image_drag.as_ref().is_some_and(|drag| drag.moving) {
            return mouse::Interaction::Grabbing;
        }
        if state.image_resize.is_some() {
            return mouse::Interaction::ResizingDiagonallyDown;
        }
        let bounds = layout.bounds();
        let origin = self.origin(bounds);
        if let Some(position) = cursor.position_over(bounds)
            && self
                .handle_at(
                    state,
                    Point::new(position.x - origin.x, position.y - origin.y),
                )
                .is_some()
        {
            return mouse::Interaction::ResizingDiagonallyDown;
        }
        if let Some(position) = cursor.position_over(bounds)
            && state
                .image_at(Point::new(position.x - origin.x, position.y - origin.y))
                .is_some()
        {
            return mouse::Interaction::Grab;
        }
        if let Some(position) = cursor.position_over(bounds)
            && state
                .task_box_at(Point::new(position.x - origin.x, position.y - origin.y))
                .is_some()
        {
            return mouse::Interaction::Pointer;
        }
        if cursor.is_over(bounds) {
            mouse::Interaction::Text
        } else {
            mouse::Interaction::default()
        }
    }
}

impl<'a, Message: 'a> From<RichEditor<'a, Message>> for Element<'a, Message, Theme, Renderer> {
    fn from(editor: RichEditor<'a, Message>) -> Self {
        Element::new(editor)
    }
}

/// Tirador de cambio de tamaño de una imagen que ocupa `rect` (esquina inferior derecha).
fn handle_rect(rect: Rectangle) -> Rectangle {
    Rectangle {
        x: rect.x + rect.width - HANDLE / 2.0,
        y: rect.y + rect.height - HANDLE / 2.0,
        width: HANDLE,
        height: HANDLE,
    }
}

/// Marco de 2 px alrededor de `rect` (por fuera).
fn outline(renderer: &mut Renderer, rect: Rectangle, color: Color) {
    let w = 2.0;
    let (x0, y0) = (rect.x - w, rect.y - w);
    let (x1, y1) = (rect.x + rect.width, rect.y + rect.height);
    let width = rect.width + 2.0 * w;
    let height = rect.height + 2.0 * w;
    fill(
        renderer,
        Rectangle {
            x: x0,
            y: y0,
            width,
            height: w,
        },
        color,
    );
    fill(
        renderer,
        Rectangle {
            x: x0,
            y: y1,
            width,
            height: w,
        },
        color,
    );
    fill(
        renderer,
        Rectangle {
            x: x0,
            y: y0,
            width: w,
            height,
        },
        color,
    );
    fill(
        renderer,
        Rectangle {
            x: x1,
            y: y0,
            width: w,
            height,
        },
        color,
    );
}

/// Casilla de la tarea de `line` (en el hueco de su `[`): un cuadro con borde o, si está
/// hecha, relleno del color de los vínculos con una marca.
fn draw_task_box(
    renderer: &mut Renderer,
    state: &State,
    line: usize,
    origin: Point,
    done: bool,
    colors: &EditorColors,
    clip: Rectangle,
) {
    let Some(layout) = state.lines.get(line) else {
        return;
    };
    let Some(column) = layout.markup.chars.iter().position(|style| style.checkbox) else {
        return;
    };
    let (Some(start), Some(end)) = (state.caret(line, column), state.caret(line, column + 1))
    else {
        return;
    };
    let side = (start.height * 0.62).min((end.x - start.x).max(start.height * 0.5));
    let bounds = Rectangle {
        x: origin.x + start.x + ((end.x - start.x) - side).max(0.0) / 2.0,
        y: origin.y + start.y + (start.height - side) / 2.0,
        width: side,
        height: side,
    };
    renderer::Renderer::fill_quad(
        renderer,
        Quad {
            bounds,
            border: iced::Border {
                color: if done {
                    colors.bookmark
                } else {
                    colors.line_number
                },
                width: 1.5,
                radius: (side * 0.22).into(),
            },
            ..Quad::default()
        },
        Background::Color(if done {
            colors.bookmark
        } else {
            Color::TRANSPARENT
        }),
    );
    if done {
        renderer.fill_text(
            Text {
                content: "✓".to_owned(),
                bounds: Size::new(side, side),
                size: Pixels(side * 0.9),
                line_height: text::LineHeight::Relative(1.0),
                font: Font::default(),
                align_x: text::Alignment::Center,
                align_y: alignment::Vertical::Center,
                shaping: text::Shaping::Advanced,
                wrapping: text::Wrapping::None,
            },
            bounds.center(),
            colors.background,
            clip,
        );
    }
}

/// Pinta el fondo de `range` (índices del documento) en la línea que empieza en
/// `line_start`. Con `continues` (la selección sigue en la línea siguiente) se alarga un
/// poco tras el final.
#[allow(clippy::too_many_arguments)]
fn fill_columns(
    renderer: &mut Renderer,
    layout: &LineLayout,
    origin: Point,
    top: f32,
    line_start: usize,
    range: &Range<usize>,
    continues: bool,
    color: Color,
) {
    let line_len = layout.text.chars().count();
    let from = range.start.saturating_sub(line_start).min(line_len);
    let to = range.end.saturating_sub(line_start).min(line_len);
    if from == to && !continues {
        return;
    }
    let b0 = layout.col_byte.get(from).copied().unwrap_or(0);
    let b1 = layout.col_byte.get(to).copied().unwrap_or(0);
    for run in layout.paragraph.buffer().layout_runs() {
        let highlight = run.highlight(
            cosmic_text::Cursor::new(0, b0),
            cosmic_text::Cursor::new(0, b1),
        );
        let (x, mut w) = match highlight {
            Some(found) => found,
            None if b0 == b1 && continues => (run.line_w, 0.0),
            None => continue,
        };
        if continues {
            w += 6.0;
        }
        fill(
            renderer,
            Rectangle {
                x: origin.x + x,
                y: origin.y + top + layout.text_top + run.line_top,
                width: w,
                height: run.line_height,
            },
            color,
        );
    }
}

/// Párrafo de una línea con el tachado (por la mitad) y el subrayado de los vínculos
/// (abajo), que iced no dibuja.
fn draw_paragraph(
    renderer: &mut Renderer,
    layout: &LineLayout,
    at: Point,
    colors: &EditorColors,
    clip: Rectangle,
) {
    renderer.fill_paragraph(&layout.paragraph, at, colors.text, clip);
    for &(span, strike, color) in &layout.lines_on {
        for rect in layout.paragraph.span_bounds(span) {
            let y = if strike {
                rect.y + rect.height * 0.55
            } else {
                rect.y + rect.height * 0.85
            };
            fill(
                renderer,
                Rectangle {
                    x: at.x + rect.x,
                    y: (at.y + y).round(),
                    width: rect.width,
                    height: 1.0,
                },
                color.unwrap_or(colors.text),
            );
        }
    }
}

/// Tabla dibujada en `at`: fondo de la cabecera, rangos resaltados (selección,
/// coincidencias; `starts`: índice del documento donde empieza la línea de cada fila),
/// celdas y bordes.
fn draw_table(
    renderer: &mut Renderer,
    table: &TableView,
    at: Point,
    starts: &[usize],
    ranges: &[(Range<usize>, Color)],
    colors: &EditorColors,
    clip: Rectangle,
) {
    let width = table.width();
    if let Some(header) = table.rows.first() {
        fill(
            renderer,
            Rectangle::new(at, Size::new(width, header.height)),
            Color {
                a: 0.06,
                ..colors.text
            },
        );
    }
    for (row, start) in table.rows.iter().zip(starts) {
        for (column, cell) in row.cells.iter().enumerate() {
            let origin = table.cell_origin(row, column, cell);
            let corner = Point::new(at.x + origin.x, at.y + origin.y);
            for (range, color) in ranges {
                fill_columns(
                    renderer,
                    &cell.layout,
                    corner,
                    0.0,
                    start + cell.start,
                    range,
                    false,
                    *color,
                );
            }
            let point = Point::new(corner.x, corner.y + cell.layout.text_top);
            draw_paragraph(renderer, &cell.layout, point, colors, clip);
        }
    }
    let border = Color {
        a: 0.25,
        ..colors.text
    };
    for row in &table.rows {
        fill(
            renderer,
            Rectangle::new(
                Point::new(at.x, (at.y + row.top).round()),
                Size::new(width, 1.0),
            ),
            border,
        );
    }
    fill(
        renderer,
        Rectangle::new(
            Point::new(at.x, (at.y + table.height).round() - 1.0),
            Size::new(width, 1.0),
        ),
        border,
    );
    let mut x = at.x;
    for column in std::iter::once(0.0).chain(table.columns.iter().copied()) {
        x += column;
        let left = if column == 0.0 { x } else { x - 1.0 };
        fill(
            renderer,
            Rectangle::new(Point::new(left.round(), at.y), Size::new(1.0, table.height)),
            border,
        );
    }
}

fn fill(renderer: &mut Renderer, bounds: Rectangle, color: Color) {
    renderer::Renderer::fill_quad(
        renderer,
        Quad {
            bounds,
            ..Quad::default()
        },
        Background::Color(color),
    );
}
