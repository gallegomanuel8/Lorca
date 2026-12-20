//! Reglas de edición del modo con formato: como las marcas de Markdown no se ven, el
//! cursor las salta, Retroceso no las rompe y Intro continúa las listas.
//!
//! En las tablas (dibujadas como tabla) se escribe dentro de las celdas: el cursor no sale
//! de ellas, ←/→ pasan de una a otra, Tab/⇧Tab van a la siguiente o la anterior, Intro a la
//! de abajo (en la última fila añade una), Retroceso y Suprimir no borran las `|`, una `|`
//! escrita o pegada se escapa y los saltos de línea pegados pasan a ser espacios.

use lorca_core::{CoreError, EditorState, Motion, Selection};
use std::ops::Range;

use lorca_formats::{
    Block, CodeFences, LineMarkup, ListContinuation, continue_list, empty_row, is_table_row,
    parse_inline, parse_line_in, spacing_column, table_alignments, table_cell_at, table_cells,
    table_snap, table_step,
};

use super::EditorAction;

/// Aplica `action` si en el modo con formato necesita un trato especial. Devuelve `None`
/// si debe aplicarse como siempre.
pub fn apply(action: &EditorAction, editor: &mut EditorState) -> Option<Result<(), CoreError>> {
    let single = editor.selections().len() == 1;
    let empty = editor.selection().is_empty();
    if single && let Some(result) = apply_in_table(action, editor) {
        return Some(result);
    }
    match action {
        EditorAction::Move {
            motion: motion @ (Motion::Left | Motion::Right),
            extend,
        } if single => {
            move_visibly(editor, *motion, *extend);
            Some(Ok(()))
        }
        EditorAction::Backspace if single && empty => Some(backspace(editor)),
        EditorAction::Delete if single && empty => {
            let (line, col) = head(editor);
            let markup = markup(editor, line);
            if let Some(run) = markup
                .hidden_runs()
                .into_iter()
                .find(|run| run.start == col && run.end < markup.chars.len())
            {
                let start = editor.buffer().line_start(line);
                editor.set_cursor(start + run.end, false);
            }
            None
        }
        EditorAction::Newline if single && empty => newline(editor),
        // Un espacio junto a una marca oculta va fuera de ella para no romper el formato.
        EditorAction::Insert(text) if single && empty => {
            let (line, col) = head(editor);
            if markup(editor, line).block != Block::Code {
                let column = spacing_column(&editor.buffer().line_text(line), col, text);
                if column != col {
                    let start = editor.buffer().line_start(line);
                    editor.set_cursor(start + column, false);
                }
            }
            None
        }
        _ => None,
    }
}

/// Tras cualquier acción, el cursor no queda antes de la marca de bloque ni dentro de una
/// marca oculta.
pub fn snap_cursor(editor: &mut EditorState) {
    if editor.selections().len() != 1 {
        return;
    }
    let selection = editor.selection();
    let (line, col) = head(editor);
    // En una tabla, dentro de una celda; la fila separadora no se ve: a la cabecera.
    let (line, col, snapped) = match table_line(editor, line) {
        Some(TableLine::Separator) => {
            let header = line - 1;
            let text = editor.buffer().line_text(header);
            let end = table_cells(&text).last().map_or(0, |cell| cell.end);
            (header, usize::MAX, end)
        }
        Some(TableLine::Row) => {
            let text = editor.buffer().line_text(line);
            (line, col, table_snap(&text, col, true))
        }
        None => (line, col, markup(editor, line).snap(col, true)),
    };
    if snapped != col {
        let start = editor.buffer().line_start(line);
        let head = start + snapped;
        let anchor = if selection.is_empty() {
            head
        } else {
            selection.anchor
        };
        editor.set_selection(Selection::new(anchor, head));
    }
}

/// Línea de una tabla dibujada como tabla.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TableLine {
    Row,
    /// La segunda (`|---|---|`), que no se ve.
    Separator,
}

/// ¿Es `line` parte de una tabla (filas seguidas, fuera del código, con la separadora en la
/// segunda)? Como las ve el editor con formato.
fn table_line(editor: &EditorState, line: usize) -> Option<TableLine> {
    let buffer = editor.buffer();
    if line >= buffer.len_lines() || !is_table_row(&buffer.line_text(line)) {
        return None;
    }
    let mut first = line;
    while first > 0 && is_table_row(&buffer.line_text(first - 1)) {
        first -= 1;
    }
    if first + 1 >= buffer.len_lines()
        || table_alignments(&buffer.line_text(first + 1)).is_none()
        || markup(editor, first).block == Block::Code
    {
        return None;
    }
    Some(if line == first + 1 {
        TableLine::Separator
    } else {
        TableLine::Row
    })
}

/// Fila de la tabla anterior (`forward` = false) o siguiente a `line`, saltando la
/// separadora.
fn neighbour_row(editor: &EditorState, line: usize, forward: bool) -> Option<usize> {
    let mut next = line;
    loop {
        next = if forward {
            next + 1
        } else {
            next.checked_sub(1)?
        };
        match table_line(editor, next)? {
            TableLine::Row => return Some(next),
            TableLine::Separator => {}
        }
    }
}

/// Pone el cursor en la línea `line`, columna `col` (con `extend`, sin mover el ancla).
fn place(editor: &mut EditorState, line: usize, col: usize, extend: bool) {
    let head = editor.buffer().line_start(line) + col;
    let anchor = if extend {
        editor.selection().anchor
    } else {
        head
    };
    editor.set_selection(Selection::new(anchor, head));
}

/// Final de la celda `index` de la fila `line` (la última si tiene menos).
fn cell_end(editor: &EditorState, line: usize, index: usize) -> usize {
    let cells = table_cells(&editor.buffer().line_text(line));
    cells.get(index).or(cells.last()).map_or(0, |cell| cell.end)
}

/// Añade una fila vacía tras `line` y deja el cursor en su celda `index`.
fn add_row(editor: &mut EditorState, line: usize, index: usize) -> Result<(), CoreError> {
    let columns = table_cells(&editor.buffer().line_text(line)).len();
    let end = editor.buffer().line_end(line);
    editor.replace_ranges(&[(end..end, format!("\n{}", empty_row(columns)))])?;
    let col = cell_end(editor, line + 1, index);
    place(editor, line + 1, col, false);
    Ok(())
}

/// Texto que se puede escribir en una celda: las `|` escapadas y sin saltos de línea.
fn cell_safe(text: &str) -> String {
    text.replace("\r\n", " ")
        .replace(['\n', '\r'], " ")
        .replace('|', "\\|")
}

/// Rangos (del documento) del contenido de las celdas que toca `range`, si empieza y acaba
/// en la misma tabla. `None` si se sale de ella.
fn cells_in(editor: &EditorState, range: &Range<usize>) -> Option<Vec<Range<usize>>> {
    let buffer = editor.buffer();
    let first = buffer.char_to_line(range.start);
    let last = buffer.char_to_line(range.end);
    let mut parts = Vec::new();
    for line in first..=last {
        match table_line(editor, line)? {
            TableLine::Separator => continue,
            TableLine::Row => {}
        }
        let start = buffer.line_start(line);
        for cell in table_cells(&buffer.line_text(line)) {
            let from = (start + cell.start).max(range.start);
            let to = (start + cell.end).min(range.end);
            if from < to {
                parts.push(from..to);
            }
        }
    }
    Some(parts)
}

/// Reglas de las tablas. `None` si la acción no es en una tabla o se aplica como siempre.
fn apply_in_table(
    action: &EditorAction,
    editor: &mut EditorState,
) -> Option<Result<(), CoreError>> {
    let selection = editor.selection().range();
    if !selection.is_empty() {
        // Con selección dentro de una tabla, se vacía lo seleccionado de cada celda (sin
        // tocar las `|`) y después se escribe lo que haya.
        let text = match action {
            EditorAction::Insert(text) | EditorAction::Paste(text) => cell_safe(text),
            EditorAction::Backspace | EditorAction::Delete | EditorAction::DeleteSelection => {
                String::new()
            }
            _ => return None,
        };
        let parts = cells_in(editor, &selection)?;
        let mut replacements: Vec<(Range<usize>, String)> = parts
            .into_iter()
            .map(|range| (range, String::new()))
            .collect();
        let at = replacements
            .first()
            .map_or(selection.start, |(range, _)| range.start);
        match replacements.first_mut() {
            Some(first) => first.1 = text.clone(),
            None => replacements.push((at..at, text.clone())),
        }
        return Some(editor.replace_ranges(&replacements).map(|_| {
            editor.set_cursor(at + text.chars().count(), false);
        }));
    }
    let (line, col) = head(editor);
    if table_line(editor, line)? != TableLine::Row {
        return None;
    }
    let text = editor.buffer().line_text(line);
    let (index, cell) = table_cell_at(&text, col)?;
    let start = editor.buffer().line_start(line);
    let local = col - cell.start;
    let content: String = text
        .chars()
        .skip(cell.start)
        .take(cell.end - cell.start)
        .collect();
    let inline = parse_inline(&content);
    let result = match action {
        EditorAction::Move {
            motion: motion @ (Motion::Left | Motion::Right),
            extend,
        } => {
            let forward = *motion == Motion::Right;
            match table_step(&text, col, forward) {
                Some(col) => place(editor, line, col, *extend),
                None => match neighbour_row(editor, line, forward) {
                    Some(row) => {
                        let cells = table_cells(&editor.buffer().line_text(row));
                        let col = if forward {
                            cells.first().map_or(0, |cell| cell.start)
                        } else {
                            cells.last().map_or(0, |cell| cell.end)
                        };
                        place(editor, row, col, *extend);
                    }
                    // Fuera de la tabla: al principio de la línea siguiente o al final de
                    // la anterior.
                    None => {
                        let buffer = editor.buffer();
                        let target = if forward {
                            (line + 1 < buffer.len_lines()).then(|| buffer.line_start(line + 1))
                        } else {
                            let separator =
                                usize::from(line > 0 && table_line(editor, line - 1).is_some());
                            line.checked_sub(1 + separator)
                                .map(|previous| buffer.line_end(previous))
                        };
                        if let Some(target) = target {
                            let anchor = if *extend {
                                editor.selection().anchor
                            } else {
                                target
                            };
                            editor.set_selection(Selection::new(anchor, target));
                        }
                    }
                },
            }
            Ok(())
        }
        EditorAction::Backspace => {
            if inline.visible_offset(local) == 0 {
                return Some(Ok(()));
            }
            if let Some(run) = inline
                .hidden_runs()
                .into_iter()
                .find(|run| run.end == local)
            {
                editor.set_cursor(start + cell.start + run.start, false);
            }
            editor.backspace()
        }
        EditorAction::Delete => {
            if inline.visible_offset(content.chars().count()) == inline.visible_offset(local) {
                return Some(Ok(()));
            }
            if let Some(run) = inline
                .hidden_runs()
                .into_iter()
                .find(|run| run.start == local)
            {
                editor.set_cursor(start + cell.start + run.end, false);
            }
            editor.delete_forward()
        }
        EditorAction::DeleteWordBackward | EditorAction::DeleteToLineStart => {
            let chars: Vec<char> = content.chars().collect();
            let mut from = local;
            if matches!(action, EditorAction::DeleteWordBackward) {
                while from > 0 && chars.get(from - 1).is_some_and(|c| c.is_whitespace()) {
                    from -= 1;
                }
                while from > 0 && chars.get(from - 1).is_some_and(|c| !c.is_whitespace()) {
                    from -= 1;
                }
            } else {
                from = 0;
            }
            let from = start + cell.start + from;
            editor
                .replace_ranges(&[(from..start + col, String::new())])
                .map(|_| editor.set_cursor(from, false))
        }
        EditorAction::DeleteWordForward => {
            let chars: Vec<char> = content.chars().collect();
            let mut to = local;
            while chars.get(to).is_some_and(|c| c.is_whitespace()) {
                to += 1;
            }
            while chars.get(to).is_some_and(|c| !c.is_whitespace()) {
                to += 1;
            }
            let at = start + col;
            editor
                .replace_ranges(&[(at..start + cell.start + to, String::new())])
                .map(|_| editor.set_cursor(at, false))
        }
        EditorAction::Insert(typed) | EditorAction::Paste(typed) => {
            editor.insert_text(&cell_safe(typed))
        }
        EditorAction::Newline => match neighbour_row(editor, line, true) {
            Some(row) => {
                let col = cell_end(editor, row, index);
                place(editor, row, col, false);
                Ok(())
            }
            None => add_row(editor, line, index),
        },
        EditorAction::Indent => {
            let cells = table_cells(&text);
            match cells.get(index + 1) {
                Some(next) => {
                    place(editor, line, next.end, false);
                    Ok(())
                }
                None => match neighbour_row(editor, line, true) {
                    Some(row) => {
                        let col = cell_end(editor, row, 0);
                        place(editor, row, col, false);
                        Ok(())
                    }
                    None => add_row(editor, line, 0),
                },
            }
        }
        EditorAction::Outdent => {
            match index.checked_sub(1) {
                Some(previous) => {
                    let col = cell_end(editor, line, previous);
                    place(editor, line, col, false);
                }
                None => {
                    if let Some(row) = neighbour_row(editor, line, false) {
                        let col = cell_end(editor, row, usize::MAX);
                        place(editor, row, col, false);
                    }
                }
            }
            Ok(())
        }
        _ => return None,
    };
    Some(result)
}

/// Análisis de la línea `line`, teniendo en cuenta los bloques de código (se recorren las
/// líneas anteriores mirando solo su comienzo).
fn markup(editor: &EditorState, line: usize) -> LineMarkup {
    let buffer = editor.buffer();
    let mut fences = CodeFences::default();
    for index in 0..line {
        // Basta el comienzo de la línea para reconocer una valla.
        let head: String = buffer
            .line(index)
            .map(|text| text.chars().take(64).collect())
            .unwrap_or_default();
        fences.next_line(&head);
    }
    let text = buffer.line_text(line);
    parse_line_in(&text, fences.next_line(&text))
}

fn head(editor: &EditorState) -> (usize, usize) {
    let position = editor.buffer().char_to_position(editor.selection().head);
    (position.line, position.column)
}

/// ← / →: se repite el movimiento hasta que el cursor cambie de sitio en pantalla (las
/// marcas ocultas no ocupan sitio).
fn move_visibly(editor: &mut EditorState, motion: Motion, extend: bool) {
    let forward = motion == Motion::Right;
    let (line, col) = head(editor);
    let before = markup(editor, line).visible_offset(col);
    for _ in 0..16 {
        let previous = editor.selection().head;
        editor.move_cursor(motion, extend);
        let (new_line, new_col) = head(editor);
        if editor.selection().head == previous || new_line != line {
            break;
        }
        let markup = markup(editor, new_line);
        let snapped = markup.snap(new_col, forward);
        if markup.visible_offset(snapped) != before {
            if snapped != new_col {
                let start = editor.buffer().line_start(new_line);
                let anchor = if extend {
                    editor.selection().anchor
                } else {
                    start + snapped
                };
                editor.set_selection(Selection::new(anchor, start + snapped));
            }
            break;
        }
    }
}

/// Retroceso: al principio de una viñeta o un título quita la marca (como en el Bloc de
/// notas); detrás de una marca oculta borra el carácter visible anterior.
fn backspace(editor: &mut EditorState) -> Result<(), CoreError> {
    let (line, col) = head(editor);
    let markup = markup(editor, line);
    let start = editor.buffer().line_start(line);
    if markup.prefix > 0 && col <= markup.prefix {
        editor.replace_ranges(&[(start..start + markup.prefix, String::new())])?;
        editor.set_cursor(start, false);
        return Ok(());
    }
    if let Some(run) = markup
        .hidden_runs()
        .into_iter()
        .find(|run| run.end == col && run.start > 0)
    {
        editor.set_cursor(start + run.start, false);
    }
    editor.backspace()
}

/// Intro en una lista: continúa la lista o, en un elemento vacío, la termina.
fn newline(editor: &mut EditorState) -> Option<Result<(), CoreError>> {
    let (line, _) = head(editor);
    if markup(editor, line).block == Block::Code {
        return None;
    }
    let text = editor.buffer().line_text(line);
    match continue_list(&text)? {
        ListContinuation::Continue(prefix) => Some(editor.insert_text(&format!("\n{prefix}"))),
        ListContinuation::End(prefix) => {
            let start = editor.buffer().line_start(line);
            Some(
                editor
                    .replace_ranges(&[(start..start + prefix, String::new())])
                    .map(|_| editor.set_cursor(start, false)),
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(text: &str, cursor: usize, action: EditorAction) -> EditorState {
        let mut editor = EditorState::from_text(text);
        editor.set_cursor(cursor, false);
        if apply(&action, &mut editor).is_none() {
            match action {
                EditorAction::Delete => editor.delete_forward().unwrap(),
                _ => unreachable!(),
            }
        }
        editor
    }

    fn right() -> EditorAction {
        EditorAction::Move {
            motion: Motion::Right,
            extend: false,
        }
    }

    #[test]
    fn arrows_skip_hidden_markers() {
        // «a **b**»: tras «a » el cursor salta los asteriscos de una vez.
        let editor = run("a **b**", 2, right());
        assert_eq!(editor.selection().head, 5);
        let editor = run(
            "a **b**",
            5,
            EditorAction::Move {
                motion: Motion::Left,
                extend: false,
            },
        );
        // Delante de la «b», dentro de la negrita (lo que se escriba irá en negrita).
        assert_eq!(editor.selection().head, 4);
    }

    #[test]
    fn backspace_removes_list_markers_and_keeps_bold_markers() {
        let editor = run("- pan", 2, EditorAction::Backspace);
        assert_eq!(editor.text(), "pan");
        let editor = run("## Título", 3, EditorAction::Backspace);
        assert_eq!(editor.text(), "Título");
        // Detrás de «**b**» borra la «b», no un asterisco.
        let editor = run("a **b**", 7, EditorAction::Backspace);
        assert_eq!(editor.text(), "a ****");
    }

    #[test]
    fn delete_skips_opening_markers() {
        let editor = run("a **b**", 2, EditorAction::Delete);
        assert_eq!(editor.text(), "a ****");
    }

    #[test]
    fn enter_continues_and_ends_lists() {
        let editor = run("- pan", 5, EditorAction::Newline);
        assert_eq!(editor.text(), "- pan\n- ");
        let editor = run("1. uno\n2. ", 10, EditorAction::Newline);
        assert_eq!(editor.text(), "1. uno\n");
    }

    #[test]
    fn space_after_bold_keeps_it_bold() {
        let mut editor = EditorState::from_text("**hola**");
        editor.set_cursor(6, false);
        // Solo coloca el cursor; la inserción es la de siempre.
        assert!(apply(&EditorAction::Insert(" ".into()), &mut editor).is_none());
        assert_eq!(editor.selection().head, 8);
    }

    const TABLE: &str = "| A | B |\n|---|---|\n| **x** | y |";

    /// Aplica `action` en la tabla con el cursor en `cursor` (debe ser una regla de tabla).
    fn in_table(cursor: usize, action: EditorAction) -> EditorState {
        let mut editor = EditorState::from_text(TABLE);
        editor.set_cursor(cursor, false);
        apply(&action, &mut editor).unwrap().unwrap();
        snap_cursor(&mut editor);
        editor
    }

    #[test]
    fn table_cursor_stays_in_cells() {
        let mut editor = EditorState::from_text(TABLE);
        // En la `|` del principio: a la primera celda.
        editor.set_cursor(0, false);
        snap_cursor(&mut editor);
        assert_eq!(editor.selection().head, 2);
        // En la separadora: al final de la cabecera.
        editor.set_cursor(12, false);
        snap_cursor(&mut editor);
        assert_eq!(editor.selection().head, 7);
    }

    #[test]
    fn table_arrows_go_from_cell_to_cell() {
        // Final de «A» → principio de «B».
        assert_eq!(in_table(3, right()).selection().head, 6);
        // Final de «B» → primera celda de la fila siguiente (saltando la separadora).
        assert_eq!(in_table(7, right()).selection().head, 22);
        let left = EditorAction::Move {
            motion: Motion::Left,
            extend: false,
        };
        assert_eq!(in_table(22, left).selection().head, 7);
    }

    #[test]
    fn table_keys_keep_the_pipes() {
        // Retroceso al principio de una celda no borra nada.
        let editor = in_table(6, EditorAction::Backspace);
        assert_eq!(editor.text(), TABLE);
        // Suprimir al final de una celda tampoco.
        let editor = in_table(3, EditorAction::Delete);
        assert_eq!(editor.text(), TABLE);
        // Un espacio al final de una celda se queda (y el cursor tras él).
        let editor = in_table(3, EditorAction::Insert(" ".into()));
        assert!(editor.text().starts_with("| A  | B |"));
        assert_eq!(editor.selection().head, 4);
        // Una `|` escrita se escapa; un salto de línea pegado pasa a ser un espacio.
        let editor = in_table(3, EditorAction::Insert("|".into()));
        assert!(editor.text().starts_with("| A\\| | B |"));
        let editor = in_table(3, EditorAction::Paste("1\n2".into()));
        assert!(editor.text().starts_with("| A1 2 | B |"));
    }

    #[test]
    fn table_tab_and_enter_move_between_cells() {
        assert_eq!(in_table(3, EditorAction::Indent).selection().head, 7);
        assert_eq!(in_table(7, EditorAction::Outdent).selection().head, 3);
        // Intro en la cabecera: a la misma celda de la fila de abajo.
        assert_eq!(in_table(7, EditorAction::Newline).selection().head, 31);
        // Intro en la última fila: una fila nueva.
        let editor = in_table(27, EditorAction::Newline);
        assert_eq!(editor.text(), format!("{TABLE}\n|  |  |"));
        assert_eq!(editor.selection().head, TABLE.chars().count() + 3);
    }

    #[test]
    fn table_selection_clears_only_cell_contents() {
        let mut editor = EditorState::from_text(TABLE);
        editor.set_selection(Selection::new(0, TABLE.chars().count()));
        apply(&EditorAction::Backspace, &mut editor)
            .unwrap()
            .unwrap();
        assert_eq!(editor.text(), "|  |  |\n|---|---|\n|  |  |");
    }

    #[test]
    fn cursor_never_rests_before_a_bullet() {
        let mut editor = EditorState::from_text("- pan");
        snap_cursor(&mut editor);
        assert_eq!(editor.selection().head, 2);
    }
}
