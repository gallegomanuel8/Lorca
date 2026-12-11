//! Sugerencias de palabras del propio documento: al escribir el comienzo de una palabra
//! se proponen las que ya aparecen en el texto (identificadores en el código, palabras en
//! el texto plano), las más cercanas al cursor primero.

use std::collections::HashSet;

use crate::Buffer;

/// Caracteres que se miran a cada lado del cursor (así el coste no crece con el documento).
const SCAN_WINDOW: usize = 200_000;
/// Longitud mínima de una palabra para proponerla.
const MIN_WORD: usize = 3;

/// ¿Forma parte de una palabra? Letras, cifras y `_` (como los identificadores).
pub fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Palabras del documento que empiezan por `prefix` (sin distinguir mayúsculas), de la más
/// cercana a `cursor` a la más lejana y como mucho `limit`. Se excluyen la que se está
/// escribiendo (la que contiene el cursor), las que son igual que `prefix`, las que
/// empiezan por una cifra y las de menos de `MIN_WORD` caracteres.
pub fn word_completions(buffer: &Buffer, cursor: usize, prefix: &str, limit: usize) -> Vec<String> {
    if prefix.is_empty() || limit == 0 {
        return Vec::new();
    }
    let prefix_lower = prefix.to_lowercase();
    let cursor = cursor.min(buffer.len_chars());
    let start = cursor.saturating_sub(SCAN_WINDOW);
    let end = cursor.saturating_add(SCAN_WINDOW).min(buffer.len_chars());
    let rope = buffer.rope().slice(start..end);

    // (distancia al cursor, palabra) de cada aparición que encaja.
    let mut found: Vec<(usize, String)> = Vec::new();
    let mut word = String::new();
    let mut word_start = start;
    for (offset, c) in rope.chars().chain(std::iter::once(' ')).enumerate() {
        let index = start + offset;
        if is_word_char(c) {
            if word.is_empty() {
                word_start = index;
            }
            word.push(c);
            continue;
        }
        if word.is_empty() {
            continue;
        }
        let taken = std::mem::take(&mut word);
        // La palabra que se está escribiendo no se propone a sí misma.
        if (word_start..=index).contains(&cursor) {
            continue;
        }
        if taken.chars().count() < MIN_WORD
            || taken == prefix
            || taken.starts_with(|c: char| c.is_numeric())
            || !taken.to_lowercase().starts_with(&prefix_lower)
        {
            continue;
        }
        let distance = if index <= cursor {
            cursor - index
        } else {
            word_start - cursor
        };
        found.push((distance, taken));
    }
    found.sort_by_key(|(distance, _)| *distance);
    let mut seen = HashSet::new();
    found
        .into_iter()
        .filter_map(|(_, word)| seen.insert(word.clone()).then_some(word))
        .take(limit)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn complete(text: &str, prefix: &str) -> Vec<String> {
        let buffer = Buffer::from_text(text);
        // Cursor al final del primer `|` (que se quita del texto).
        let cursor = text.chars().position(|c| c == '|').unwrap_or(text.len());
        let buffer = {
            let mut b = buffer;
            if text.contains('|') {
                b.remove(cursor..cursor + 1).unwrap();
            }
            b
        };
        word_completions(&buffer, cursor, prefix, 10)
    }

    #[test]
    fn nearest_words_come_first() {
        let words = complete("contador cosa\ncontenido co| x\ncontrol", "co");
        assert_eq!(words, ["contenido", "control", "cosa", "contador"]);
    }

    #[test]
    fn the_word_being_typed_is_not_proposed() {
        assert_eq!(complete("valor = 1\nval|", "val"), ["valor"]);
        assert!(complete("valor|", "valor").is_empty());
    }

    #[test]
    fn prefix_ignores_case_and_words_are_unique() {
        let words = complete("Hola hola holanda\nho|", "ho");
        assert_eq!(words, ["holanda", "hola", "Hola"]);
    }

    #[test]
    fn short_and_numeric_words_are_skipped() {
        assert_eq!(complete("ab abc 123abc ab_c\nab|", "ab"), ["ab_c", "abc"]);
    }

    #[test]
    fn identifiers_keep_underscores_and_accents() {
        let words = complete("mi_variable canción\nmi| can", "mi");
        assert_eq!(words, ["mi_variable"]);
        let words = complete("mi_variable canción\ncan|", "can");
        assert_eq!(words, ["canción"]);
    }
}
