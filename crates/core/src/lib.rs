//! Núcleo de edición de Lorca: buffer, cursores, selecciones, ediciones y deshacer/rehacer.
//!
//! Este crate no depende de ninguna biblioteca de interfaz gráfica. Todo el texto se
//! guarda en memoria con finales de línea LF; el formato original del archivo
//! (codificación y finales de línea) se conserva en [`TextFormat`] y se restaura al guardar.

mod bookmarks;
mod buffer;
mod cursors;
pub mod display;
mod edit;
mod editor;
mod encoding;
mod error;
mod history;
mod line_ending;
mod position;
mod selection;
mod stats;
mod text_format;
mod words;
mod wrap;

pub use bookmarks::Bookmarks;
pub use buffer::Buffer;
pub use cursors::Cursors;
pub use edit::Edit;
pub use editor::{EditorState, Motion};
pub use encoding::{Decoded, TextEncoding, decode, decode_as, encode};
pub use error::CoreError;
pub use history::{EditKind, History, Transaction};
pub use line_ending::LineEnding;
pub use position::Position;
pub use selection::Selection;
pub use stats::TextStats;
pub use text_format::{LoadedText, TextFormat, load_bytes, save_bytes};
pub use words::{is_word_char, word_completions};
pub use wrap::{Row, Rows, WrapLayout, wrap_line};
