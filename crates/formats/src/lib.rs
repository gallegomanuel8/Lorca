//! Formateadores (JSON, SQL), conversión de mayúsculas, formato con marcas de Markdown
//! (negrita, cursiva, listas) y Markdown a HTML y PDF.
//!
//! Funciones puras sobre texto, sin dependencias de interfaz.

mod case;
mod html;
mod image;
mod json;
mod markdown;
mod markup;
mod pdf;
mod rich;
mod sql;
mod table;

pub use case::{Case, change_case};
pub use html::html_to_markdown;
pub use image::{
    ImageRef, insert_images, move_line, parse_image, set_image_target, set_image_width,
};
pub use json::{FormatError, format_json, minify_json};
pub use markdown::markdown_to_html;
pub use markup::{
    Inline, ListKind, MarkupEdit, TableEdit, clear_formatting, edit_table, heading_level, in_table,
    indent_list, insert_link, insert_table, is_list_item, set_heading, toggle_inline, toggle_list,
};
pub use pdf::{FontFiles, PdfError, PdfFonts, markdown_to_pdf};
pub use rich::{
    Block, CharStyle, CodeFences, LineMarkup, ListContinuation, continue_list, parse_inline,
    parse_line, parse_line_in, spacing_column, toggle_task, typed_markdown, typing_style,
};
pub use sql::format_sql;
pub use table::{
    CellAlign, empty_row, is_table_row, table_alignments, table_cell_at, table_cells, table_snap,
    table_step,
};
