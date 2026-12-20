//! Filas de las tablas de Markdown (`| a | b |`) para dibujarlas como tabla en el texto con
//! formato: dónde está el contenido de cada celda y la alineación de cada columna (la fila
//! separadora `|---|:---:|---:|`).

use std::ops::Range;

use crate::rich::parse_inline;

/// Alineación de una columna.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CellAlign {
    #[default]
    Left,
    Center,
    Right,
}

/// ¿Es una fila de tabla? (Empieza por `|`, como las que crea «Insertar tabla».)
pub fn is_table_row(line: &str) -> bool {
    line.trim_start().starts_with('|')
}

/// Contenido de cada celda de una fila: rangos de caracteres de la línea, sin el espacio de
/// relleno de cada lado (`| a |`); los demás espacios son contenido, para poder escribirlos
/// al final de una celda. Una celda solo con espacios queda vacía, tras el primero (ahí se
/// escribe). Las `|`
/// escapadas (`\|`) o dentro de código (`` `a|b` ``) no separan. Vacío si no es una fila
/// de tabla.
pub fn table_cells(line: &str) -> Vec<Range<usize>> {
    if !is_table_row(line) {
        return Vec::new();
    }
    let chars: Vec<char> = line.chars().collect();
    // Posiciones de las `|` que separan celdas.
    let mut pipes = Vec::new();
    let mut in_code = false;
    let mut escaped = false;
    for (index, c) in chars.iter().enumerate() {
        match c {
            _ if escaped => escaped = false,
            '\\' => escaped = true,
            '`' => in_code = !in_code,
            '|' if !in_code => pipes.push(index),
            _ => {}
        }
    }
    // Lo que va detrás de la última `|` solo es una celda si tiene algo.
    let end = chars.len();
    if pipes
        .last()
        .is_some_and(|last| chars[last + 1..].iter().any(|c| !c.is_whitespace()))
    {
        pipes.push(end);
    }
    pipes
        .windows(2)
        .map(|pair| {
            let (open, close) = (pair[0], pair[1]);
            let inner = chars.get(open + 1..close).unwrap_or_default();
            if inner.iter().all(|c| c.is_whitespace()) {
                // Vacía: el hueco para escribir va tras el espacio que sigue a la `|`.
                let at = (open + 2).min(close);
                return at..at;
            }
            let from = if inner.first() == Some(&' ') {
                open + 2
            } else {
                open + 1
            };
            let to = if inner.last() == Some(&' ') {
                close - 1
            } else {
                close
            };
            from..to.max(from)
        })
        .collect()
}

/// Alineación de cada columna si `line` es la fila separadora (`|---|:--:|`); `None` si no.
pub fn table_alignments(line: &str) -> Option<Vec<CellAlign>> {
    let cells = table_cells(line);
    if cells.is_empty() {
        return None;
    }
    let chars: Vec<char> = line.chars().collect();
    cells
        .into_iter()
        .map(|range| {
            let cell: String = chars.get(range)?.iter().collect();
            let dashes = cell.trim_matches(':');
            if dashes.is_empty() || !dashes.chars().all(|c| c == '-') {
                return None;
            }
            Some(match (cell.starts_with(':'), cell.ends_with(':')) {
                (true, true) => CellAlign::Center,
                (false, true) => CellAlign::Right,
                _ => CellAlign::Left,
            })
        })
        .collect()
}

/// Fila vacía de `columns` celdas (al escribir en una queda `| texto |`).
pub fn empty_row(columns: usize) -> String {
    format!("|{}", "  |".repeat(columns.max(1)))
}

/// Celda de la fila que contiene la columna `col` (entre su inicio y su final, ambos
/// incluidos) y su rango.
pub fn table_cell_at(line: &str, col: usize) -> Option<(usize, Range<usize>)> {
    table_cells(line)
        .into_iter()
        .enumerate()
        .find(|(_, range)| range.start <= col && col <= range.end)
}

/// Texto de una celda.
fn cell_text(line: &str, range: &Range<usize>) -> String {
    line.chars()
        .skip(range.start)
        .take(range.end - range.start)
        .collect()
}

/// Columna válida para el cursor en una fila dibujada como tabla: dentro de una celda (no
/// en las `|` ni en los espacios de relleno) y fuera de sus marcas ocultas (`**`…). Fuera
/// de las celdas va a la más cercana por la izquierda (al principio, a la primera).
pub fn table_snap(line: &str, col: usize, forward: bool) -> usize {
    let cells = table_cells(line);
    let Some(first) = cells.first() else {
        return col;
    };
    let range = cells
        .iter()
        .find(|range| range.start <= col && col <= range.end)
        .or_else(|| cells.iter().rfind(|range| range.end < col))
        .unwrap_or(first);
    let col = col.clamp(range.start, range.end);
    let markup = parse_inline(&cell_text(line, range));
    range.start + markup.snap(col - range.start, forward)
}

/// ← (`forward` = false) o → en una fila dibujada como tabla: la columna siguiente que se
/// ve distinta (saltando las marcas ocultas) o, en el borde de una celda, el final de la
/// anterior o el principio de la siguiente. `None` si sale de la fila.
pub fn table_step(line: &str, col: usize, forward: bool) -> Option<usize> {
    let cells = table_cells(line);
    let col = table_snap(line, col, forward);
    let index = cells
        .iter()
        .position(|range| range.start <= col && col <= range.end)?;
    let range = cells.get(index)?;
    let markup = parse_inline(&cell_text(line, range));
    let len = range.end - range.start;
    let local = col - range.start;
    let before = markup.visible_offset(local);
    if forward {
        if local == len || markup.visible_offset(len) == before {
            return cells.get(index + 1).map(|next| next.start);
        }
        let to = (local + 1..=len)
            .find(|&c| markup.visible_offset(c) != before)
            .unwrap_or(len);
        Some(range.start + markup.snap(to, true))
    } else {
        if before == 0 {
            return index
                .checked_sub(1)
                .and_then(|previous| cells.get(previous))
                .map(|previous| previous.end);
        }
        let to = (0..local)
            .rev()
            .find(|&c| markup.visible_offset(c) != before)
            .unwrap_or(0);
        Some(range.start + markup.snap(to, false))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(line: &str) -> Vec<String> {
        let chars: Vec<char> = line.chars().collect();
        table_cells(line)
            .into_iter()
            .map(|range| chars[range].iter().collect())
            .collect()
    }

    #[test]
    fn cells_without_surrounding_spaces() {
        assert_eq!(texts("| **Ugreen** | 10 Gbps |"), ["**Ugreen**", "10 Gbps"]);
        assert_eq!(texts("|a|b"), ["a", "b"]);
        assert_eq!(texts("| a |  |"), ["a", ""]);
        assert_eq!(table_cells("| a |  |"), vec![2..3, 6..6]);
        assert_eq!(table_cells(&empty_row(2)), vec![2..2, 5..5]);
        // Un espacio escrito al final de una celda es contenido.
        assert_eq!(texts("| a  | b |"), ["a ", "b"]);
        assert!(texts("a | b").is_empty());
    }

    #[test]
    fn escaped_pipes_and_code_do_not_split() {
        assert_eq!(texts(r"| a \| b | `x|y` |"), [r"a \| b", "`x|y`"]);
    }

    #[test]
    fn cell_ranges_are_in_characters() {
        assert_eq!(table_cells("| Año | µs |"), vec![2..5, 8..10]);
    }

    #[test]
    fn cursor_stays_inside_the_cells() {
        let line = "| **ab** | c |";
        // En la `|` o en el relleno: al principio de la celda.
        assert_eq!(table_snap(line, 0, true), 2);
        assert_eq!(table_snap(line, 1, true), 2);
        // Dentro de una marca oculta: fuera de ella.
        assert_eq!(table_snap(line, 3, true), 4);
        assert_eq!(table_snap(line, 2, true), 2);
        assert_eq!(table_snap(line, 9, true), 8);
        assert_eq!(table_snap(line, 14, true), 12);
        assert_eq!(table_cell_at(line, 11), Some((1, 11..12)));
    }

    #[test]
    fn arrows_move_through_cells() {
        let line = "| **ab** | c |";
        // Dentro de la negrita, de letra en letra.
        assert_eq!(table_step(line, 4, true), Some(5));
        // Tras la última letra (aún en negrita); otra vez → ya es la celda siguiente.
        assert_eq!(table_step(line, 5, true), Some(6));
        assert_eq!(table_step(line, 6, true), Some(11));
        // Del final de una celda al principio de la siguiente.
        assert_eq!(table_step(line, 8, true), Some(11));
        assert_eq!(table_step(line, 12, true), None);
        assert_eq!(table_step(line, 11, false), Some(8));
        assert_eq!(table_step(line, 8, false), Some(5));
        assert_eq!(table_step(line, 5, false), Some(4));
        assert_eq!(table_step(line, 2, false), None);
        assert_eq!(table_step(line, 4, false), None);
        // Celdas vacías.
        let row = empty_row(2);
        assert_eq!(table_step(&row, 2, true), Some(5));
        assert_eq!(table_step(&row, 5, false), Some(2));
    }

    #[test]
    fn alignments_from_the_separator() {
        assert_eq!(
            table_alignments("|---|:---:|---:|:--|"),
            Some(vec![
                CellAlign::Left,
                CellAlign::Center,
                CellAlign::Right,
                CellAlign::Left
            ])
        );
        assert_eq!(table_alignments("| a | b |"), None);
        assert_eq!(table_alignments("| --- | x |"), None);
    }
}
