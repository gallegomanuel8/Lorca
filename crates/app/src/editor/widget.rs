//! Widget de edición de código: dibuja el buffer y traduce eventos en acciones.

use iced::advanced::layout::{self, Layout};
use iced::advanced::renderer::{self, Quad, Renderer as _};
use iced::advanced::text::{self, Paragraph as _, Renderer as _, Text};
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
use std::ops::Range;

use lorca_core::{EditorState, LineEnding, Row, Rows, display};
use lorca_syntax::Highlights;

use super::action::CompletionKey;
use super::keymap::{KeyCommand, editing_key, map_key};
use super::palette::EditorColors;
use super::scrollbar::{ARROW_DELAY, ARROW_REPEAT, Axis, Hit, SCROLLBAR_SIZE, Track};
use super::view::{longest_line, max_scroll};
use super::{ClickKind, DocView, EditorAction, Metrics, TEXT_PADDING, TOP_PADDING, Viewport};

/// Periodo de parpadeo del cursor.
const BLINK_MILLIS: u128 = 530;

/// Crea el widget de edición para un documento.
pub fn code_editor<'a, Message>(
    editor: &'a EditorState,
    view: &'a DocView,
    focused: bool,
    highlights: Option<&'a Highlights>,
    decorations: Decorations<'a>,
    options: ViewOptions,
    on_action: impl Fn(EditorAction) -> Message + 'a,
) -> CodeEditor<'a, Message> {
    CodeEditor {
        editor,
        view,
        focused,
        highlights,
        decorations,
        options,
        colors: None,
        on_action: Box::new(on_action),
    }
}

/// Qué elementos invisibles se dibujan.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct ViewOptions {
    /// Espacios (·) y tabuladores (→).
    pub whitespace: bool,
    /// Etiqueta del final de línea del documento al final de cada línea.
    pub line_ending: Option<LineEnding>,
    pub indent_guides: bool,
    pub metrics: Metrics,
    /// Hay un desplegable de autocompletado: ↑, ↓, Intro y Tab son para él.
    pub completion_open: bool,
    /// Intro acepta la propuesta (si no, solo Tab: en texto plano Intro sigue siendo un
    /// salto de línea).
    pub completion_enter: bool,
}

/// Gravedad de un subrayado de diagnóstico.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnderlineKind {
    Error,
    Warning,
    Info,
}

/// Rango (en caracteres) subrayado con una línea ondulada.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Underline {
    pub range: Range<usize>,
    pub kind: UnderlineKind,
}

/// Rangos (en caracteres, ordenados y sin solapes) que se resaltan bajo el texto.
#[derive(Debug, Clone, Copy, Default)]
pub struct Decorations<'a> {
    /// Coincidencias de la búsqueda actual.
    pub matches: &'a [Range<usize>],
    /// Índice en `matches` de la coincidencia seleccionada.
    pub current: Option<usize>,
    /// Coincidencias marcadas con «Marcar todo».
    pub marks: &'a [Range<usize>],
    /// Diagnósticos del servidor de lenguaje, ordenados por inicio.
    pub underlines: &'a [Underline],
}

/// Widget de edición. Ver el módulo [`crate::editor`].
pub struct CodeEditor<'a, Message> {
    editor: &'a EditorState,
    view: &'a DocView,
    focused: bool,
    /// Resaltado del documento; puede ir una revisión por detrás mientras se recalcula.
    highlights: Option<&'a Highlights>,
    decorations: Decorations<'a>,
    options: ViewOptions,
    /// Colores del tema activo; sin ellos se derivan del tema de iced.
    colors: Option<&'a EditorColors>,
    on_action: Box<dyn Fn(EditorAction) -> Message + 'a>,
}

impl<Message> std::fmt::Debug for CodeEditor<'_, Message> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CodeEditor")
            .field("selection", &self.editor.selection())
            .field("view", &self.view)
            .field("focused", &self.focused)
            .finish_non_exhaustive()
    }
}

/// Estado interno del widget que persiste entre fotogramas.
#[derive(Debug)]
struct State {
    cell_width: f32,
    /// Tamaño de fuente con el que se midió `cell_width`.
    measured_for: f32,
    last_click: Option<mouse::Click>,
    dragging: bool,
    modifiers: keyboard::Modifiers,
    /// Momento desde el que se cuenta el parpadeo (se reinicia al teclear).
    blink_epoch: Instant,
    now: Instant,
    window_focused: bool,
    reported: Option<Viewport>,
    reported_cursor: Option<Point>,
    preedit: Option<input_method::Preedit>,
    /// Línea más larga (en caracteres) para la versión del documento indicada.
    longest: Option<(u64, usize)>,
    /// Arrastre de una barra de desplazamiento: eje y distancia del puntero al inicio del
    /// tirador.
    scroll_drag: Option<(Axis, f32)>,
    /// Flecha de una barra mantenida pulsada: eje, sentido (hacia el final) y momento
    /// del siguiente paso.
    arrow_hold: Option<(Axis, bool, Instant)>,
    /// Rueda acumulada para el zoom (ver `zoom_steps`).
    zoom_pending: f32,
}

impl Default for State {
    fn default() -> Self {
        let now = Instant::now();
        Self {
            cell_width: 0.0,
            measured_for: 0.0,
            last_click: None,
            dragging: false,
            modifiers: keyboard::Modifiers::default(),
            blink_epoch: now,
            now,
            window_focused: true,
            reported: None,
            reported_cursor: None,
            preedit: None,
            longest: None,
            scroll_drag: None,
            arrow_hold: None,
            zoom_pending: 0.0,
        }
    }
}

impl State {
    fn cursor_visible(&self) -> bool {
        let elapsed = self
            .now
            .saturating_duration_since(self.blink_epoch)
            .as_millis();
        (elapsed / BLINK_MILLIS).is_multiple_of(2)
    }

    fn longest(&self) -> usize {
        self.longest.map_or(0, |(_, longest)| longest)
    }

    fn restart_blink(&mut self) {
        self.blink_epoch = Instant::now();
        self.now = self.blink_epoch;
    }
}

/// Rectángulos del widget calculados a partir de sus límites.
struct Geometry {
    /// Límites del widget, con el margen superior.
    outer: Rectangle,
    /// Zona de las filas (sin el margen superior).
    bounds: Rectangle,
    gutter: Rectangle,
    text_area: Rectangle,
    cell: f32,
    metrics: Metrics,
    /// Filas visuales (líneas, o más con ajuste de línea).
    row_count: usize,
    /// Caracteres de la línea más larga (para la barra horizontal; 0 con ajuste de línea).
    longest: usize,
}

impl Geometry {
    fn new(outer: Rectangle, cell: f32, rows: Rows<'_>, longest: usize, metrics: Metrics) -> Self {
        let top = TOP_PADDING.min(outer.height);
        let bounds = Rectangle {
            y: outer.y + top,
            height: outer.height - top,
            ..outer
        };
        let line_count = rows.row(rows.count()).line + 1;
        let digits = line_count.to_string().len().max(3);
        let gutter_width = (digits as f32 + 2.0) * cell;
        let gutter = Rectangle {
            width: gutter_width.min(bounds.width),
            ..bounds
        };
        let text_area = Rectangle {
            x: bounds.x + gutter.width,
            width: (bounds.width - gutter.width).max(0.0),
            ..bounds
        };
        Self {
            outer,
            bounds,
            gutter,
            text_area,
            cell,
            metrics,
            row_count: rows.count(),
            longest: if rows.is_wrapped() { 0 } else { longest },
        }
    }

    fn row_y(&self, row: usize, view: &DocView) -> f32 {
        self.bounds.y + row as f32 * self.metrics.line_height - view.scroll_y
    }

    fn cell_x(&self, cells: usize, view: &DocView) -> f32 {
        self.text_area.x + TEXT_PADDING + cells as f32 * self.cell - view.scroll_x
    }

    /// Anchura útil para el texto (sin la barra vertical).
    fn text_width(&self) -> f32 {
        (self.text_area.width - TEXT_PADDING - SCROLLBAR_SIZE).max(0.0)
    }

    /// `true` si alguna línea no cabe a lo ancho: entonces hay barra horizontal.
    fn has_horizontal_bar(&self) -> bool {
        self.longest as f32 * self.cell > self.text_width()
    }

    fn viewport(&self) -> Viewport {
        let bar = if self.has_horizontal_bar() {
            SCROLLBAR_SIZE
        } else {
            0.0
        };
        Viewport {
            width: self.text_width(),
            height: (self.bounds.height - bar).max(0.0),
            cell_width: self.cell,
            metrics: self.metrics,
        }
    }

    /// Barra vertical (rectángulo y tirador), si el documento no cabe a lo alto.
    fn vertical_bar(&self, view: &DocView) -> Option<(Rectangle, Track)> {
        let viewport = self.viewport();
        let (_, max_y) = max_scroll(viewport, self.row_count, self.longest);
        let rect = Rectangle {
            x: self.bounds.x + self.bounds.width - SCROLLBAR_SIZE,
            y: self.bounds.y,
            width: SCROLLBAR_SIZE,
            height: viewport.height,
        };
        let content = self.row_count as f32 * self.metrics.line_height;
        Track::new(
            rect.y,
            rect.height,
            viewport.height,
            content,
            max_y,
            view.scroll_y,
        )
        .map(|track| (rect, track))
    }

    /// Barra horizontal (rectángulo y tirador), si alguna línea no cabe a lo ancho.
    fn horizontal_bar(&self, view: &DocView) -> Option<(Rectangle, Track)> {
        let viewport = self.viewport();
        let (max_x, _) = max_scroll(viewport, self.row_count, self.longest);
        let rect = Rectangle {
            x: self.text_area.x,
            y: self.bounds.y + self.bounds.height - SCROLLBAR_SIZE,
            width: (self.text_area.width - SCROLLBAR_SIZE).max(0.0),
            height: SCROLLBAR_SIZE,
        };
        let content = self.longest as f32 * self.cell;
        Track::new(
            rect.x,
            rect.width,
            viewport.width,
            content,
            max_x,
            view.scroll_x,
        )
        .map(|track| (rect, track))
    }

    /// Barra bajo `point`, si la hay.
    fn bar_at(&self, point: Point, view: &DocView) -> Option<(Axis, Track)> {
        if let Some((rect, track)) = self.vertical_bar(view)
            && rect.contains(point)
        {
            return Some((Axis::Vertical, track));
        }
        if let Some((rect, track)) = self.horizontal_bar(view)
            && rect.contains(point)
        {
            return Some((Axis::Horizontal, track));
        }
        None
    }

    fn bar(&self, axis: Axis, view: &DocView) -> Option<Track> {
        match axis {
            Axis::Vertical => self.vertical_bar(view),
            Axis::Horizontal => self.horizontal_bar(view),
        }
        .map(|(_, track)| track)
    }

    fn page_lines(&self) -> usize {
        ((self.bounds.height / self.metrics.line_height).floor() as usize)
            .saturating_sub(1)
            .max(1)
    }
}

impl<'a, Message> CodeEditor<'a, Message> {
    /// Usa los colores del tema activo.
    pub fn colors(mut self, colors: &'a EditorColors) -> Self {
        self.colors = Some(colors);
        self
    }

    /// Filas visuales del documento (con el ajuste de línea de la vista, si lo hay).
    fn rows(&self) -> Rows<'a> {
        Rows::new(
            self.editor.buffer(),
            self.view.wrap.layout(),
            self.options.metrics.tab_width,
        )
    }

    fn geometry(&self, bounds: Rectangle, state: &State) -> Geometry {
        Geometry::new(
            bounds,
            state.cell_width,
            self.rows(),
            state.longest(),
            self.options.metrics,
        )
    }

    /// Índice de carácter más cercano a un punto de la pantalla.
    fn index_at(&self, point: Point, geometry: &Geometry) -> usize {
        let rows = self.rows();
        let y = point.y - geometry.bounds.y + self.view.scroll_y;
        let row = if y <= 0.0 {
            0
        } else {
            (y / geometry.metrics.line_height) as usize
        };
        let row = row.min(rows.count().saturating_sub(1));
        let cells =
            (point.x - geometry.text_area.x - TEXT_PADDING + self.view.scroll_x) / geometry.cell;
        rows.index_at(row, cells)
    }

    /// Rectángulo del cursor principal en pantalla.
    fn cursor_rect(&self, geometry: &Geometry) -> Rectangle {
        self.cursor_rect_at(self.editor.selection().head, geometry)
    }

    /// Rectángulo de un cursor situado en el índice `head`.
    fn cursor_rect_at(&self, head: usize, geometry: &Geometry) -> Rectangle {
        let (row, cells) = self.rows().locate(head);
        Rectangle {
            x: geometry.cell_x(cells, self.view).floor(),
            y: geometry.row_y(row, self.view),
            width: 2.0,
            height: geometry.metrics.line_height,
        }
    }

    fn input_method<'b>(&self, state: &'b State, geometry: &Geometry) -> InputMethod<&'b str> {
        if !self.focused || !state.window_focused {
            return InputMethod::Disabled;
        }
        InputMethod::Enabled {
            cursor: self.cursor_rect(geometry),
            purpose: input_method::Purpose::Normal,
            preedit: state.preedit.as_ref().map(input_method::Preedit::as_ref),
        }
    }

    fn publish(&self, shell: &mut Shell<'_, Message>, action: EditorAction) {
        shell.publish((self.on_action)(action));
    }
}

impl<Message> Widget<Message, Theme, Renderer> for CodeEditor<'_, Message> {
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
        _renderer: &Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        let state = tree.state.downcast_mut::<State>();
        let metrics = self.options.metrics;
        if state.cell_width <= 0.0 || state.measured_for != metrics.font_size {
            state.cell_width = measure_cell_width(metrics);
            state.measured_for = metrics.font_size;
        }
        // Recorrer todas las líneas solo cuando cambia el documento, no en cada evento.
        let version = self.editor.version();
        if state.longest.is_none_or(|(cached, _)| cached != version) {
            state.longest = Some((version, longest_line(self.editor.buffer())));
        }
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
        let geometry = self.geometry(layout.bounds(), state);

        match event {
            Event::Window(window::Event::Focused) => {
                state.window_focused = true;
                state.restart_blink();
                shell.request_redraw();
            }
            Event::Window(window::Event::Unfocused) => {
                state.window_focused = false;
                state.dragging = false;
                state.scroll_drag = None;
                state.arrow_hold = None;
                shell.request_redraw();
            }
            Event::Window(window::Event::RedrawRequested(now)) => {
                state.now = *now;
                let viewport = geometry.viewport();
                if state.reported != Some(viewport) {
                    state.reported = Some(viewport);
                    self.publish(shell, EditorAction::Viewport(viewport));
                }
                if self.focused {
                    let rect = self.cursor_rect(&geometry);
                    let point = Point::new(rect.x, rect.y + rect.height);
                    if state.reported_cursor != Some(point) {
                        state.reported_cursor = Some(point);
                        self.publish(shell, EditorAction::CursorPoint(point));
                    }
                }
                if self.focused && state.window_focused {
                    let elapsed = now.saturating_duration_since(state.blink_epoch).as_millis();
                    let wait = BLINK_MILLIS - elapsed % BLINK_MILLIS;
                    let wait = u64::try_from(wait).unwrap_or(1);
                    shell.request_redraw_at(*now + Duration::from_millis(wait));
                }
                // Flecha mantenida pulsada: repite el paso a su ritmo.
                if let Some((axis, forward, next)) = state.arrow_hold {
                    let next = if *now >= next {
                        self.publish(shell, arrow_step(axis, forward, &geometry));
                        *now + ARROW_REPEAT
                    } else {
                        next
                    };
                    state.arrow_hold = Some((axis, forward, next));
                    shell.request_redraw_at(next);
                }
                shell.request_input_method(&self.input_method(state, &geometry));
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
                if self.options.completion_open
                    && let Some(key) =
                        completion_key(key, *modifiers, self.options.completion_enter)
                {
                    self.publish(shell, EditorAction::Completion(key));
                    shell.capture_event();
                    return;
                }
                let Some(command) = map_key(
                    key,
                    *physical_key,
                    *modifiers,
                    text.as_deref(),
                    geometry.page_lines(),
                ) else {
                    return;
                };
                match command {
                    KeyCommand::Edit(EditorAction::CollapseSelection)
                        if self.editor.selection().is_empty()
                            && self.editor.selections().len() == 1 =>
                    {
                        return;
                    }
                    KeyCommand::Edit(action) => self.publish(shell, action),
                    // Con varios cursores se copian todas las selecciones, una por línea.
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
            Event::InputMethod(event) if self.focused && !shell.is_event_captured() => {
                match event {
                    input_method::Event::Opened => {
                        state.preedit = Some(input_method::Preedit::new());
                        shell.request_redraw();
                    }
                    input_method::Event::Closed => {
                        state.preedit = None;
                        shell.request_redraw();
                    }
                    input_method::Event::Preedit(content, selection) => {
                        state.preedit = Some(input_method::Preedit {
                            content: content.clone(),
                            selection: selection.clone(),
                            text_size: Some(Pixels(geometry.metrics.font_size)),
                        });
                        shell.request_redraw();
                    }
                    input_method::Event::Commit(content) => {
                        self.publish(shell, EditorAction::Insert(content.clone()));
                        state.restart_blink();
                        shell.capture_event();
                    }
                }
            }
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                let Some(position) = cursor.position_over(geometry.bounds) else {
                    return;
                };
                // Barras de desplazamiento: las flechas avanzan (y repiten mientras se
                // mantienen pulsadas), el tirador se arrastra y un clic en la guía lo centra
                // en ese punto y sigue arrastrando.
                if let Some((axis, track)) = geometry.bar_at(position, self.view) {
                    let along = along(axis, position);
                    match track.hit(along) {
                        hit @ (Hit::Back | Hit::Forward) => {
                            let forward = hit == Hit::Forward;
                            self.publish(shell, arrow_step(axis, forward, &geometry));
                            let next = Instant::now() + ARROW_DELAY;
                            state.arrow_hold = Some((axis, forward, next));
                            shell.request_redraw_at(next);
                        }
                        Hit::Thumb => {
                            state.scroll_drag = Some((axis, along - track.thumb_start));
                        }
                        Hit::Guide => {
                            let grab = track.thumb_length / 2.0;
                            self.publish(shell, scroll_to(axis, track.scroll_at(along - grab)));
                            state.scroll_drag = Some((axis, grab));
                        }
                    }
                    shell.capture_event();
                    return;
                }
                let click = mouse::Click::new(position, mouse::Button::Left, state.last_click);
                state.last_click = Some(click);
                state.dragging = true;
                let kind = match click.kind() {
                    mouse::click::Kind::Single => ClickKind::Single,
                    mouse::click::Kind::Double => ClickKind::Double,
                    mouse::click::Kind::Triple => ClickKind::Triple,
                };
                let extend = kind == ClickKind::Single && state.modifiers.shift();
                let index = self.index_at(position, &geometry);
                // ⌘+clic (Ctrl+clic) va a la definición.
                if kind == ClickKind::Single && state.modifiers.command() {
                    state.dragging = false;
                    self.publish(shell, EditorAction::GoToDefinition { index });
                    shell.capture_event();
                    return;
                }
                // ⌥+clic (Alt+clic) añade un cursor.
                if kind == ClickKind::Single && state.modifiers.alt() {
                    state.dragging = false;
                    self.publish(shell, EditorAction::AddCursor { index });
                    state.restart_blink();
                    shell.capture_event();
                    return;
                }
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
            Event::Mouse(mouse::Event::CursorMoved { position }) if state.scroll_drag.is_some() => {
                if let Some((axis, grab)) = state.scroll_drag
                    && let Some(track) = geometry.bar(axis, self.view)
                {
                    let target = track.scroll_at(along(axis, *position) - grab);
                    self.publish(shell, scroll_to(axis, target));
                }
                shell.capture_event();
            }
            Event::Mouse(mouse::Event::CursorMoved { position }) if state.dragging => {
                let index = self.index_at(*position, &geometry);
                if index != self.editor.selection().head {
                    self.publish(shell, EditorAction::Drag { index });
                }
            }
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Right)) => {
                let Some(position) = cursor.position_over(geometry.bounds) else {
                    return;
                };
                let index = self.index_at(position, &geometry);
                self.publish(shell, EditorAction::ContextMenu { index, position });
                shell.capture_event();
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => {
                state.dragging = false;
                state.scroll_drag = None;
                state.arrow_hold = None;
            }
            // ⌘ + rueda (Ctrl fuera de macOS) amplía o reduce la letra.
            Event::Mouse(mouse::Event::WheelScrolled { delta })
                if cursor.is_over(geometry.bounds) && state.modifiers.command() =>
            {
                let steps = super::zoom_steps(&mut state.zoom_pending, *delta);
                if steps != 0 {
                    self.publish(shell, EditorAction::Zoom(steps));
                }
                shell.capture_event();
            }
            Event::Mouse(mouse::Event::WheelScrolled { delta })
                if cursor.is_over(geometry.bounds) =>
            {
                let (mut dx, mut dy) = match delta {
                    mouse::ScrollDelta::Lines { x, y } => (
                        -x * geometry.cell * 3.0,
                        -y * geometry.metrics.line_height * 3.0,
                    ),
                    mouse::ScrollDelta::Pixels { x, y } => (-x, -y),
                };
                // Mayús + rueda desplaza en horizontal (Windows y Linux).
                if state.modifiers.shift() && dx == 0.0 {
                    std::mem::swap(&mut dx, &mut dy);
                }
                self.publish(shell, EditorAction::Scroll { dx, dy });
                shell.capture_event();
            }
            _ => {}
        }
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut Renderer,
        theme: &Theme,
        _style: &renderer::Style,
        layout: Layout<'_>,
        _cursor: mouse::Cursor,
        _viewport: &Rectangle,
    ) {
        let state = tree.state.downcast_ref::<State>();
        let buffer = self.editor.buffer();
        let line_count = buffer.len_lines();
        let rows = self.rows();
        let geometry = self.geometry(layout.bounds(), state);
        let derived;
        let colors = match self.colors {
            Some(colors) => colors,
            None => {
                derived = EditorColors::new(None, theme);
                &derived
            }
        };
        let view = self.view;

        // El margen superior toma el color de lo que tiene debajo.
        fill(renderer, geometry.outer, colors.background);
        fill(
            renderer,
            Rectangle {
                y: geometry.outer.y,
                height: geometry.gutter.height + (geometry.bounds.y - geometry.outer.y),
                ..geometry.gutter
            },
            colors.gutter,
        );

        let first_row = (view.scroll_y / geometry.metrics.line_height)
            .floor()
            .max(0.0) as usize;
        let last_row = (((view.scroll_y + geometry.bounds.height) / geometry.metrics.line_height)
            .ceil() as usize)
            .min(rows.count());
        // Filas visibles con su línea, su texto y sus índices en el documento.
        let visible: Vec<VisibleRow> = (first_row..last_row)
            .map(|index| VisibleRow::new(&rows, index, &geometry, view))
            .collect();
        let first_line = visible.first().map_or(0, |v| v.row.line);
        let last_line = visible.last().map_or(0, |v| v.row.line + 1);
        let first_cell = (view.scroll_x / geometry.cell).floor().max(0.0) as usize;
        let visible_cells = (geometry.text_area.width / geometry.cell).ceil() as usize + 2;

        let selection = self.editor.selection();
        let selections = self.editor.selections();
        let cursor_line = buffer.char_to_line(selection.head);

        // Números de línea.
        renderer.with_layer(geometry.gutter, |renderer| {
            for visible in visible.iter().filter(|v| v.row.is_first()) {
                let line = visible.row.line;
                let color = if line == cursor_line {
                    colors.line_number_active
                } else {
                    colors.line_number
                };
                if self.editor.bookmarks().contains(line) {
                    let size = geometry.metrics.line_height * 0.45;
                    renderer::Renderer::fill_quad(
                        renderer,
                        Quad {
                            bounds: Rectangle {
                                x: geometry.gutter.x + geometry.cell * 0.4,
                                y: visible.y + (geometry.metrics.line_height - size) / 2.0,
                                width: size,
                                height: size,
                            },
                            border: iced::Border {
                                radius: (size / 2.0).into(),
                                ..iced::Border::default()
                            },
                            ..Quad::default()
                        },
                        Background::Color(colors.bookmark),
                    );
                }
                renderer.fill_text(
                    Text {
                        content: (line + 1).to_string(),
                        bounds: Size::new(geometry.gutter.width, geometry.metrics.line_height),
                        align_x: text::Alignment::Right,
                        ..text_style(geometry.metrics)
                    },
                    Point::new(
                        geometry.gutter.x + geometry.gutter.width - geometry.cell,
                        visible.y,
                    ),
                    color,
                    geometry.gutter,
                );
            }
        });

        let guides = if self.options.indent_guides {
            indent_guides(
                self.editor,
                first_line,
                last_line,
                geometry.metrics.tab_width,
            )
        } else {
            Vec::new()
        };

        // Texto, selección y cursor.
        renderer.with_layer(geometry.text_area, |renderer| {
            for visible in &visible {
                let VisibleRow {
                    row,
                    ref text,
                    line_start,
                    line_end,
                    y,
                } = *visible;
                let line = row.line;
                // Hay un salto de línea real al final de la fila (no un corte del ajuste).
                let newline = row.last && line + 1 < line_count;

                if line == cursor_line && selection.is_empty() && self.focused {
                    fill(
                        renderer,
                        Rectangle {
                            y,
                            height: geometry.metrics.line_height,
                            ..geometry.text_area
                        },
                        colors.current_line,
                    );
                }

                let decorations = self.decorations;
                let line_ranges = LineRanges {
                    text,
                    line_start,
                    line_end,
                    newline,
                    y,
                };
                line_ranges.fill(renderer, &geometry, view, decorations.marks, colors.mark);
                line_ranges.fill(renderer, &geometry, view, decorations.matches, colors.found);
                if let Some(current) = decorations.current.and_then(|i| decorations.matches.get(i))
                {
                    line_ranges.fill(
                        renderer,
                        &geometry,
                        view,
                        std::slice::from_ref(current),
                        colors.found_current,
                    );
                }

                // Selecciones (todas las de los cursores) que tocan esta línea.
                let first = selections.partition_point(|s| s.end() < line_start);
                for selected in selections
                    .iter()
                    .skip(first)
                    .map(lorca_core::Selection::range)
                {
                    if selected.start > line_end {
                        break;
                    }
                    if selected.is_empty()
                        || selected.end <= line_start && selected.start < line_start
                    {
                        continue;
                    }
                    let start = selected.start.max(line_start) - line_start;
                    let end = selected.end.min(line_end) - line_start;
                    let mut end_cells =
                        display::visual_column(text, end, geometry.metrics.tab_width);
                    // Si la selección incluye el salto de línea, se marca una celda más.
                    if selected.end > line_end && newline {
                        end_cells += 1;
                    }
                    let start_cells =
                        display::visual_column(text, start, geometry.metrics.tab_width);
                    let x = geometry.cell_x(start_cells, view);
                    fill(
                        renderer,
                        Rectangle {
                            x,
                            y,
                            width: (end_cells.saturating_sub(start_cells)) as f32 * geometry.cell,
                            height: geometry.metrics.line_height,
                        },
                        colors.selection,
                    );
                }

                if let Some(&indent) = guides.get(line - first_line).filter(|_| row.is_first()) {
                    for column in (0..indent).step_by(geometry.metrics.tab_width) {
                        fill(
                            renderer,
                            Rectangle {
                                x: geometry.cell_x(column, view).floor(),
                                y,
                                width: 1.0,
                                height: geometry.metrics.line_height,
                            },
                            colors.guide,
                        );
                    }
                }
                if self.options.whitespace {
                    draw_whitespace(
                        renderer,
                        &geometry,
                        view,
                        text,
                        y,
                        first_cell,
                        visible_cells,
                        colors.whitespace,
                    );
                }
                if let Some(ending) = self.options.line_ending
                    && newline
                {
                    let cells =
                        display::visual_column(text, usize::MAX, geometry.metrics.tab_width);
                    let label = ending.label();
                    let x = geometry.cell_x(cells, view) + 4.0;
                    let width = label.len() as f32 * 6.0 + 6.0;
                    renderer::Renderer::fill_quad(
                        renderer,
                        Quad {
                            bounds: Rectangle {
                                x,
                                y: y + 4.0,
                                width,
                                height: geometry.metrics.line_height - 8.0,
                            },
                            border: iced::Border {
                                radius: 3.0.into(),
                                ..iced::Border::default()
                            },
                            ..Quad::default()
                        },
                        Background::Color(colors.guide),
                    );
                    renderer.fill_text(
                        Text {
                            content: label.to_owned(),
                            size: Pixels(9.0),
                            font: Font::default(),
                            align_y: alignment::Vertical::Center,
                            ..text_style(geometry.metrics)
                        },
                        Point::new(x + 3.0, y + geometry.metrics.line_height / 2.0),
                        colors.line_number,
                        geometry.text_area,
                    );
                }

                let spans = self.highlights.map_or(&[][..], |h| h.line(line));
                let mut next_span = 0;
                let runs = display::visible_runs(
                    text,
                    first_cell,
                    visible_cells,
                    geometry.metrics.tab_width,
                    |index| {
                        // Los tramos usan columnas de la línea; la fila puede empezar después.
                        let index = index + row.start;
                        while spans.get(next_span).is_some_and(|s| s.end <= index) {
                            next_span += 1;
                        }
                        spans
                            .get(next_span)
                            .filter(|s| s.start <= index)
                            .map(|s| s.kind)
                    },
                );
                for underline in self.decorations.underlines {
                    let color = match underline.kind {
                        UnderlineKind::Error => colors.error,
                        UnderlineKind::Warning => colors.warning,
                        UnderlineKind::Info => colors.info,
                    };
                    line_ranges.underline(renderer, &geometry, view, &underline.range, color);
                }
                for run in runs {
                    if run.text.trim().is_empty() {
                        continue;
                    }
                    let style = colors.style(run.style);
                    renderer.fill_text(
                        Text {
                            content: run.text,
                            font: style.font,
                            ..text_style(geometry.metrics)
                        },
                        Point::new(geometry.cell_x(run.start_cell, view), y),
                        style.color.unwrap_or(colors.text),
                        geometry.text_area,
                    );
                }
            }

            if self.focused && state.window_focused && state.cursor_visible() {
                for selection in self.editor.selections() {
                    fill(
                        renderer,
                        self.cursor_rect_at(selection.head, &geometry),
                        colors.cursor,
                    );
                }
            }
        });

        // Barras de desplazamiento en una capa propia: dentro de una capa iced pinta el
        // texto encima de los rectángulos, y las líneas largas las taparían.
        renderer.with_layer(geometry.bounds, |renderer| {
            if let Some((rect, track)) = geometry.vertical_bar(view) {
                draw_bar(renderer, Axis::Vertical, rect, track, colors);
            }
            if let Some((rect, track)) = geometry.horizontal_bar(view) {
                draw_bar(renderer, Axis::Horizontal, rect, track, colors);
            }
        });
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
        let geometry = self.geometry(layout.bounds(), state);
        // Sobre las barras (o arrastrándolas), la flecha normal en vez del cursor de texto.
        let on_bar = cursor
            .position()
            .is_some_and(|point| geometry.bar_at(point, self.view).is_some());
        if on_bar || state.scroll_drag.is_some() {
            mouse::Interaction::default()
        } else if cursor.is_over(geometry.text_area) {
            mouse::Interaction::Text
        } else {
            mouse::Interaction::default()
        }
    }
}

impl<'a, Message: 'a> From<CodeEditor<'a, Message>> for Element<'a, Message, Theme, Renderer> {
    fn from(editor: CodeEditor<'a, Message>) -> Self {
        Element::new(editor)
    }
}

/// Anchura (en celdas) de las guías de indentación de cada línea visible. Las líneas en
/// blanco toman la menor indentación de la línea con texto anterior y la siguiente.
fn indent_guides(editor: &EditorState, first: usize, last: usize, tab_width: usize) -> Vec<usize> {
    /// Hasta dónde se buscan líneas con texto alrededor de una línea en blanco.
    const LOOKAROUND: usize = 200;
    let buffer = editor.buffer();
    let indent_of = |line: usize| leading_indent(&buffer.line_text(line), tab_width);
    (first..last)
        .map(|line| {
            indent_of(line).unwrap_or_else(|| {
                let previous = (line.saturating_sub(LOOKAROUND)..line)
                    .rev()
                    .find_map(&indent_of);
                let next =
                    (line + 1..(line + LOOKAROUND).min(buffer.len_lines())).find_map(&indent_of);
                previous.unwrap_or(0).min(next.unwrap_or(0))
            })
        })
        .collect()
}

/// Celdas de sangría al principio de la línea, o `None` si está en blanco.
fn leading_indent(text: &str, tab_width: usize) -> Option<usize> {
    let mut visual = 0;
    for c in text.chars() {
        match c {
            ' ' | '\t' => visual += display::char_cells(c, visual, tab_width),
            _ => return Some(visual),
        }
    }
    None
}

/// Dibuja un punto en cada espacio y una flecha en cada tabulador de la parte visible.
#[allow(clippy::too_many_arguments)] // Son las coordenadas de la línea; agruparlas no aclara.
fn draw_whitespace(
    renderer: &mut Renderer,
    geometry: &Geometry,
    view: &DocView,
    text: &str,
    y: f32,
    first_cell: usize,
    visible_cells: usize,
    color: Color,
) {
    let mut visual = 0;
    for c in text.chars() {
        let width = display::char_cells(c, visual, geometry.metrics.tab_width);
        if visual >= first_cell + visible_cells {
            break;
        }
        if visual + width > first_cell {
            let x = geometry.cell_x(visual, view);
            let middle = y + geometry.metrics.line_height / 2.0;
            match c {
                ' ' => fill(
                    renderer,
                    Rectangle {
                        x: (x + geometry.cell / 2.0 - 1.0).round(),
                        y: (middle - 1.0).round(),
                        width: 2.0,
                        height: 2.0,
                    },
                    color,
                ),
                '\t' => {
                    let end = geometry.cell_x(visual + width, view) - 3.0;
                    let start = x + 2.0;
                    fill(
                        renderer,
                        Rectangle {
                            x: start,
                            y: middle.round(),
                            width: (end - start).max(1.0),
                            height: 1.0,
                        },
                        color,
                    );
                    fill(
                        renderer,
                        Rectangle {
                            x: end - 1.0,
                            y: middle.round() - 3.0,
                            width: 1.0,
                            height: 7.0,
                        },
                        color,
                    );
                }
                _ => {}
            }
        }
        visual += width;
    }
}

/// Fila visible: su línea y tramo, su texto y sus índices de carácter en el documento.
struct VisibleRow {
    row: Row,
    text: String,
    line_start: usize,
    line_end: usize,
    y: f32,
}

impl VisibleRow {
    fn new(rows: &Rows<'_>, index: usize, geometry: &Geometry, view: &DocView) -> Self {
        let row = rows.row(index);
        let text = rows.text(row);
        let line_start = rows.buffer().line_start(row.line) + row.start;
        let line_end = line_start + text.chars().count();
        Self {
            row,
            text,
            line_start,
            line_end,
            y: geometry.row_y(index, view),
        }
    }
}

/// Una fila visible, para pintar los tramos de rangos que caen en ella.
struct LineRanges<'a> {
    text: &'a str,
    line_start: usize,
    /// Índice del salto de línea (o del final del texto o de la fila).
    line_end: usize,
    /// La fila termina en un salto de línea real (no en un corte del ajuste de línea).
    newline: bool,
    y: f32,
}

impl LineRanges<'_> {
    /// Línea ondulada bajo la parte de `range` que cae en la fila. Un rango vacío marca
    /// una celda.
    fn underline(
        &self,
        renderer: &mut Renderer,
        geometry: &Geometry,
        view: &DocView,
        range: &Range<usize>,
        color: Color,
    ) {
        if range.start > self.line_end
            || range.end < self.line_start
            || (!range.is_empty() && range.end == self.line_start)
        {
            return;
        }
        let tab_width = geometry.metrics.tab_width;
        let from = range.start.max(self.line_start) - self.line_start;
        let to = range.end.min(self.line_end) - self.line_start;
        let from_cells = display::visual_column(self.text, from, tab_width);
        let cells = display::visual_column(self.text, to, tab_width)
            .saturating_sub(from_cells)
            .max(1);
        let x0 = geometry.cell_x(from_cells, view);
        let width = cells as f32 * geometry.cell;
        let base = self.y + geometry.metrics.line_height - 3.0;
        // Ondas de 2 píxeles: un tramo arriba y otro abajo, alternos.
        let step: f32 = 2.0;
        let mut x = x0;
        let mut up = false;
        while x < x0 + width {
            fill(
                renderer,
                Rectangle {
                    x,
                    y: if up { base - 1.0 } else { base },
                    width: step.min(x0 + width - x),
                    height: 1.5,
                },
                color,
            );
            x += step;
            up = !up;
        }
    }

    /// Pinta la parte de cada rango que cae en la línea. Si un rango sigue en la línea
    /// siguiente, se marca también la celda del salto.
    fn fill(
        &self,
        renderer: &mut Renderer,
        geometry: &Geometry,
        view: &DocView,
        ranges: &[Range<usize>],
        color: Color,
    ) {
        let first = ranges.partition_point(|r| r.end <= self.line_start);
        for range in ranges.iter().skip(first) {
            if range.start > self.line_end {
                break;
            }
            let start = range.start.max(self.line_start) - self.line_start;
            let end = range.end.min(self.line_end) - self.line_start;
            let start_cells = display::visual_column(self.text, start, geometry.metrics.tab_width);
            let mut end_cells = display::visual_column(self.text, end, geometry.metrics.tab_width);
            if range.end > self.line_end && self.newline {
                end_cells += 1;
            }
            fill(
                renderer,
                Rectangle {
                    x: geometry.cell_x(start_cells, view),
                    y: self.y,
                    width: end_cells.saturating_sub(start_cells) as f32 * geometry.cell,
                    height: geometry.metrics.line_height,
                },
                color,
            );
        }
    }
}

/// Tecla para el desplegable de autocompletado (sin modificadores).
fn completion_key(
    key: &keyboard::Key,
    modifiers: keyboard::Modifiers,
    enter: bool,
) -> Option<CompletionKey> {
    use keyboard::key::Named;
    if modifiers.command() || modifiers.alt() || modifiers.shift() || modifiers.control() {
        return None;
    }
    match key {
        keyboard::Key::Named(Named::ArrowUp) => Some(CompletionKey::Up),
        keyboard::Key::Named(Named::ArrowDown) => Some(CompletionKey::Down),
        keyboard::Key::Named(Named::Tab) => Some(CompletionKey::Accept),
        keyboard::Key::Named(Named::Enter) if enter => Some(CompletionKey::Accept),
        _ => None,
    }
}

/// Coordenada de `point` a lo largo del eje de una barra.
fn along(axis: Axis, point: Point) -> f32 {
    match axis {
        Axis::Vertical => point.y,
        Axis::Horizontal => point.x,
    }
}

/// Acción que lleva la vista a `scroll` en el eje de una barra.
fn scroll_to(axis: Axis, scroll: f32) -> EditorAction {
    match axis {
        Axis::Vertical => EditorAction::ScrollTo {
            x: None,
            y: Some(scroll),
        },
        Axis::Horizontal => EditorAction::ScrollTo {
            x: Some(scroll),
            y: None,
        },
    }
}

/// Dibuja una barra: la guía (opaca, con el color del canal de números para que no se vea
/// el texto por debajo) y, encima, el tirador.
fn draw_bar(
    renderer: &mut Renderer,
    axis: Axis,
    rect: Rectangle,
    track: Track,
    colors: &EditorColors,
) {
    fill(renderer, rect, colors.gutter);
    // El tirador se separa 2 px de los bordes de la guía para que se distinga.
    let thumb = match axis {
        Axis::Vertical => Rectangle {
            x: rect.x + 2.0,
            y: track.thumb_start,
            width: rect.width - 4.0,
            height: track.thumb_length,
        },
        Axis::Horizontal => Rectangle {
            x: track.thumb_start,
            y: rect.y + 2.0,
            width: track.thumb_length,
            height: rect.height - 4.0,
        },
    };
    renderer::Renderer::fill_quad(
        renderer,
        Quad {
            bounds: thumb,
            border: iced::Border {
                radius: 3.0.into(),
                ..iced::Border::default()
            },
            ..Quad::default()
        },
        Background::Color(colors.scrollbar),
    );

    if track.arrow > 0.0 {
        let half = track.arrow / 2.0;
        let (back, forward) = match axis {
            Axis::Vertical => (
                Point::new(rect.x + rect.width / 2.0, track.start - half),
                Point::new(rect.x + rect.width / 2.0, track.start + track.length + half),
            ),
            Axis::Horizontal => (
                Point::new(track.start - half, rect.y + rect.height / 2.0),
                Point::new(
                    track.start + track.length + half,
                    rect.y + rect.height / 2.0,
                ),
            ),
        };
        draw_arrow(renderer, axis, false, back, colors.line_number);
        draw_arrow(renderer, axis, true, forward, colors.line_number);
    }
}

/// Triángulo de una flecha centrado en `center`, hecho con tiras de 1 px (los quads de
/// iced son rectángulos y así no depende de que la fuente tenga ▲▼◀▶).
fn draw_arrow(renderer: &mut Renderer, axis: Axis, forward: bool, center: Point, color: Color) {
    const ROWS: usize = 4;
    let center = Point::new(center.x.round(), center.y.round());
    for row in 0..ROWS {
        // La punta es la tira más corta: arriba/izquierda si apunta hacia atrás.
        let width = 2.0 * (row as f32 + 1.0);
        let offset = if forward {
            (ROWS - 1 - row) as f32
        } else {
            row as f32
        } - ROWS as f32 / 2.0;
        let bounds = match axis {
            Axis::Vertical => Rectangle {
                x: center.x - width / 2.0,
                y: center.y + offset,
                width,
                height: 1.0,
            },
            Axis::Horizontal => Rectangle {
                x: center.x + offset,
                y: center.y - width / 2.0,
                width: 1.0,
                height: width,
            },
        };
        fill(renderer, bounds, color);
    }
}

/// Paso de una flecha: una línea en vertical, tres caracteres en horizontal.
fn arrow_step(axis: Axis, forward: bool, geometry: &Geometry) -> EditorAction {
    let sign = if forward { 1.0 } else { -1.0 };
    match axis {
        Axis::Vertical => EditorAction::Scroll {
            dx: 0.0,
            dy: sign * geometry.metrics.line_height,
        },
        Axis::Horizontal => EditorAction::Scroll {
            dx: sign * geometry.cell * 3.0,
            dy: 0.0,
        },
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

/// Estilo común del texto del editor (el contenido se rellena en cada uso).
fn text_style(metrics: Metrics) -> Text<String, Font> {
    Text {
        content: String::new(),
        bounds: Size::new(f32::INFINITY, metrics.line_height),
        size: Pixels(metrics.font_size),
        line_height: text::LineHeight::Absolute(Pixels(metrics.line_height)),
        font: Font::MONOSPACE,
        align_x: text::Alignment::Left,
        align_y: alignment::Vertical::Top,
        shaping: text::Shaping::Advanced,
        wrapping: text::Wrapping::None,
    }
}

/// Mide la anchura de una celda de la fuente monoespaciada.
fn measure_cell_width(metrics: Metrics) -> f32 {
    const SAMPLE: &str = "MMMMMMMMMM";
    let style = text_style(metrics);
    let paragraph = <Renderer as text::Renderer>::Paragraph::with_text(Text {
        content: SAMPLE,
        shaping: text::Shaping::Basic,
        ..style.with_content(SAMPLE)
    });
    let width = paragraph.min_bounds().width / SAMPLE.len() as f32;
    if width > 0.0 {
        width
    } else {
        metrics.font_size * 0.6
    }
}
