//! Filas de las tablas de Markdown (`| a | b |`) para dibujarlas como tabla en el texto con
//! formato: dónde está el contenido de cada celda y la alineación de cada columna (la fila
//! separadora `|---|:---:|---:|`).

use std::ops::Range;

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

/// Contenido de cada celda de una fila: rangos de caracteres de la línea, sin los espacios
/// de alrededor. Las `|` escapadas (`\|`) o dentro de código (`` `a|b` ``) no separan.
/// Vacío si no es una fila de tabla.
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
            let (mut from, mut to) = (pair[0] + 1, pair[1]);
            while from < to && chars[from].is_whitespace() {
                from += 1;
            }
            while to > from && chars[to - 1].is_whitespace() {
                to -= 1;
            }
            from..to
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
