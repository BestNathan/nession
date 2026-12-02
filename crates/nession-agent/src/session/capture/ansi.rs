//! The styled-grid parser behind terminal Snapshots (#4860).
//!
//! tmux hands back the authoritative grid with SGR escapes (`capture-pane
//! -e`): one physical row per line, cells in the order they are displayed.
//! Both halves of a Snapshot are derived from this one parse — the readable
//! text and the PNG — so they cannot describe different screens.
//!
//! This is a real state machine, not a regular expression over the bytes.
//! OSC (hyperlinks, titles), DCS, CSI and lone ESC sequences are consumed
//! whole — an OSC payload that contains `m` or `[` must never leak into the
//! text as if it were printable content, and a sequence split across a row is
//! still one sequence because the parser streams across rows. Only printable
//! Unicode becomes a cell; C0/C1 controls, DEL and a bare carriage return are
//! dropped, tab is expanded at the classic eight-column stops, and invalid
//! UTF-8 is decoded with `U+FFFD` replacement (a stated policy, not silent
//! loss).
//!
//! Trailing padding policy: this parser keeps every cell it was given,
//! including styled trailing spaces, because the image needs their
//! background. [`row_text`] then trims only trailing ASCII spaces — the
//! padding tmux emits for the rest of the pane — from the text half. Blank
//! rows stay blank rows, indentation is a leading property and is untouched,
//! and no other whitespace is collapsed.

use unicode_width::UnicodeWidthChar;

/// A terminal colour as the capture needs to reproduce it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum Color {
    /// The terminal's own default.
    #[default]
    Default,
    /// Palette index 0–255.
    Indexed(u8),
    /// 24-bit RGB.
    Rgb(u8, u8, u8),
}

/// The attributes that survive to a Snapshot cell.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Style {
    pub fg: Color,
    pub bg: Color,
    pub bold: bool,
    pub reverse: bool,
    pub hidden: bool,
    /// Attributes the deterministic renderer cannot represent. They are
    /// counted and disclosed, never silently rendered as something else.
    pub italic: bool,
    pub underline: bool,
    pub strikethrough: bool,
    pub dim: bool,
}

impl Style {
    pub(crate) fn unsupported(self) -> bool {
        self.italic || self.underline || self.strikethrough || self.dim
    }
}

/// One display cell: the grapheme's text (a base character plus any combining
/// marks), the columns it occupies, and its style.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Cell {
    pub text: String,
    /// 1 for a normal character, 2 for a wide one. A combining mark widens the
    /// previous cell's text without adding a cell of its own.
    pub width: u8,
    pub style: Style,
}

impl Cell {
    fn blank(style: Style) -> Self {
        Self {
            text: " ".to_string(),
            width: 1,
            style,
        }
    }
}

/// One physical row of the grid.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct StyledRow {
    pub cells: Vec<Cell>,
}

impl StyledRow {
    pub(crate) fn width(&self) -> usize {
        self.cells.iter().map(|cell| usize::from(cell.width)).sum()
    }

    /// Pad the row to `cols` with default-styled blanks.
    pub(crate) fn padded(&self, cols: u16) -> Vec<Cell> {
        let mut cells = self.cells.clone();
        let mut width = self.width();
        while width < usize::from(cols) {
            cells.push(Cell::blank(Style::default()));
            width += 1;
        }
        cells
    }
}

/// Parse every row of one `capture-pane -e` answer.
///
/// Returns at least one row; a capture with no bytes is an empty grid, which
/// the caller turns into a geometry mismatch rather than an invented screen.
pub(crate) fn parse_grid(raw: &[u8]) -> Vec<StyledRow> {
    let text = String::from_utf8_lossy(raw);
    let mut rows = Vec::new();
    let mut current = StyledRow::default();
    let mut style = Style::default();
    let mut chars = text.chars().peekable();

    while let Some(ch) = chars.next() {
        match ch {
            '\n' => rows.push(std::mem::take(&mut current)),
            '\u{1b}' => apply_escape(&mut chars, &mut style),
            '\t' => {
                let column = current.width();
                let spaces = 8 - (column % 8);
                for _ in 0..spaces {
                    current.cells.push(Cell::blank(style));
                }
            }
            // tmux's grid has no carriage returns; a stray one is terminal
            // state, not content, and must not become a printable cell.
            '\r' => {}
            c if c.is_control() => {}
            c => push_char(&mut current, c, style),
        }
    }
    // A capture ends with a newline, so the last `\n` already pushed the final
    // row. An answer that did not end that way still has content to keep.
    if !current.cells.is_empty() {
        rows.push(current);
    }
    rows
}

fn push_char(row: &mut StyledRow, ch: char, style: Style) {
    let width = ch.width().unwrap_or(0);
    if width == 0 {
        // A combining mark belongs to the cell it modifies. Text keeps it;
        // the image renderer counts it as an unrendered glyph.
        if let Some(last) = row.cells.last_mut() {
            last.text.push(ch);
        }
        return;
    }
    row.cells.push(Cell {
        text: ch.to_string(),
        width: u8::try_from(width.min(2)).unwrap_or(2),
        style,
    });
}

/// Consume one ESC-initiated sequence, applying SGR when it is one.
///
/// Everything else (OSC/DCS/CSI non-SGR/single-character escapes) is consumed
/// without effect. OSC hyperlink text is never made executable: the sequence
/// is dropped and only its visible label cells remain.
fn apply_escape(chars: &mut std::iter::Peekable<std::str::Chars<'_>>, style: &mut Style) {
    let Some(kind) = chars.next() else { return };
    match kind {
        '[' => {
            // CSI: parameter bytes 0x30–0x3F, intermediates 0x20–0x2F, one
            // final byte 0x40–0x7E. `m` is the only sequence we act on.
            let mut params = String::new();
            while let Some(&next) = chars.peek() {
                if ('\u{30}'..='\u{3f}').contains(&next) {
                    params.push(next);
                    chars.next();
                } else {
                    break;
                }
            }
            while let Some(&next) = chars.peek() {
                if ('\u{20}'..='\u{2f}').contains(&next) {
                    chars.next();
                } else {
                    break;
                }
            }
            let final_byte = chars.next();
            if final_byte == Some('m') {
                apply_sgr(style, &params);
            }
        }
        ']' => {
            // OSC: terminated by BEL or ST (ESC \). A bare ESC followed by
            // anything else still ends the string; consuming to the next
            // newline would eat the screen after a malformed sequence.
            consume_osc(chars);
        }
        'P' | 'X' | '^' | '_' => {
            // DCS / SOS / PM / APC: string sequences, ended by ST.
            consume_string(chars, '\u{1b}');
        }
        '(' | ')' | '*' | '+' | '#' | '%' => {
            // Charset / line-drawing selection: one designator byte.
            chars.next();
        }
        _ => {}
    }
}

/// Consume an OSC string, stopping after BEL or the two-byte ST (`ESC \`).
fn consume_osc(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) {
    while let Some(next) = chars.next() {
        if next == '\u{7}' {
            return;
        }
        if next == '\u{1b}' {
            if chars.peek() == Some(&'\\') {
                chars.next();
            }
            return;
        }
    }
}

/// Consume a control string, stopping after its terminator.
fn consume_string(chars: &mut std::iter::Peekable<std::str::Chars<'_>>, terminator: char) {
    while let Some(next) = chars.next() {
        if next == terminator {
            // An ESC terminator is the two-byte ST (`ESC \`); the backslash
            // itself is part of the sequence.
            if terminator == '\u{1b}' && chars.peek() == Some(&'\\') {
                chars.next();
            }
            return;
        }
    }
}

fn apply_sgr(style: &mut Style, params: &str) {
    if params.is_empty() {
        *style = Style::default();
        return;
    }
    // Semicolon and colon are both parameter separators in the SGR forms tmux
    // emits (`38;5;n`, `38;2;r;g;b`, and the newer colon subparameters).
    let numbers: Vec<u16> = params
        .split([';', ':'])
        .filter(|part| !part.is_empty())
        .filter_map(|part| part.parse::<u16>().ok())
        .collect();
    let mut index = 0;
    while let Some(&value) = numbers.get(index) {
        index += 1;
        match value {
            0 => *style = Style::default(),
            1 => style.bold = true,
            2 => style.dim = true,
            3 => style.italic = true,
            4 => style.underline = true,
            7 => style.reverse = true,
            8 => style.hidden = true,
            9 => style.strikethrough = true,
            22 => {
                style.bold = false;
                style.dim = false;
            }
            23 => style.italic = false,
            24 => style.underline = false,
            27 => style.reverse = false,
            28 => style.hidden = false,
            29 => style.strikethrough = false,
            // The match arms bound every palette value to 0..=15, so these
            // conversions cannot truncate; the fallback keeps the parser total.
            30..=37 => style.fg = Color::Indexed(u8::try_from(value - 30).unwrap_or(0)),
            39 => style.fg = Color::Default,
            40..=47 => style.bg = Color::Indexed(u8::try_from(value - 40).unwrap_or(0)),
            49 => style.bg = Color::Default,
            90..=97 => style.fg = Color::Indexed(u8::try_from(value - 90 + 8).unwrap_or(0)),
            100..=107 => style.bg = Color::Indexed(u8::try_from(value - 100 + 8).unwrap_or(0)),
            38 | 48 => {
                let Some(&kind) = numbers.get(index) else {
                    continue;
                };
                index += 1;
                let color = match kind {
                    5 => {
                        let Some(&n) = numbers.get(index) else {
                            continue;
                        };
                        index += 1;
                        Color::Indexed(u8::try_from(n).unwrap_or(255))
                    }
                    2 => {
                        let (Some(&r), Some(&g), Some(&b)) = (
                            numbers.get(index),
                            numbers.get(index + 1),
                            numbers.get(index + 2),
                        ) else {
                            continue;
                        };
                        index += 3;
                        Color::Rgb(
                            u8::try_from(r).unwrap_or(255),
                            u8::try_from(g).unwrap_or(255),
                            u8::try_from(b).unwrap_or(255),
                        )
                    }
                    _ => continue,
                };
                if value == 38 {
                    style.fg = color;
                } else {
                    style.bg = color;
                }
            }
            _ => {}
        }
    }
}

/// The readable half of one physical row.
///
/// Only trailing ASCII spaces are removed — the pane-padding tmux emits to the
/// right of the text. Leading indentation, internal spacing, box drawing and
/// blank rows are preserved exactly.
pub(crate) fn row_text(row: &StyledRow) -> String {
    let mut text = String::with_capacity(row.width());
    for cell in &row.cells {
        text.push_str(&cell.text);
    }
    text.trim_end_matches(' ').to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(rows: &[StyledRow]) -> Vec<String> {
        rows.iter().map(row_text).collect()
    }

    #[test]
    fn sgr_is_consumed_and_attributes_land_on_cells() {
        let grid = parse_grid(b"\x1b[1;31mRED\x1b[0m plain\n\x1b[7mrev\x1b[27m\n");
        assert_eq!(texts(&grid), vec!["RED plain", "rev"]);
        let red = &grid[0].cells[0];
        assert!(red.style.bold);
        assert_eq!(red.style.fg, Color::Indexed(1));
        let plain = &grid[0].cells[3];
        assert_eq!(plain.style, Style::default());
        assert!(grid[1].cells[0].style.reverse);
    }

    #[test]
    fn osc_dcs_and_csi_never_leak_into_text() {
        // A hyperlink's OSC payload contains an `m` and a `[`; a DCS payload
        // contains printable words. Neither may become a cell, and the label
        // between them must survive.
        let raw = b"\x1b]8;;https://example.com/x[y]m\x1b\\LINK\x1b]8;;\x1b\\\x1bP1;2;text\x1b\\DCS\x1b[2Kclear\n";
        let grid = parse_grid(raw);
        assert_eq!(texts(&grid), vec!["LINKDCSclear"]);
    }

    #[test]
    fn unicode_wide_combining_and_box_drawing_are_preserved() {
        let grid = parse_grid("a\u{0301}界├─┐\n".as_bytes());
        let row = &grid[0];
        assert_eq!(row.cells[0].text, "a\u{0301}");
        assert_eq!(row.cells[1].text, "界");
        assert_eq!(row.cells[1].width, 2);
        assert_eq!(row_text(row), "a\u{0301}界├─┐");
        assert_eq!(row.width(), 1 + 2 + 3);
    }

    #[test]
    fn invalid_utf8_is_replaced_not_dropped_silently() {
        let grid = parse_grid(b"ok\xffbad\n");
        assert_eq!(texts(&grid), vec!["ok\u{fffd}bad"]);
    }

    #[test]
    fn tabs_expand_at_eight_column_stops_and_controls_are_dropped() {
        let grid = parse_grid(b"ab\tc\r\x07\x1b[0m\n");
        assert_eq!(texts(&grid), vec!["ab      c"]);
    }

    #[test]
    fn trailing_padding_is_trimmed_but_indentation_and_blank_lines_remain() {
        let grid = parse_grid(b"  indented   \n\nbox   \n");
        assert_eq!(texts(&grid), vec!["  indented", "", "box"]);
        // The cells themselves, not only the text, carry the padding: the
        // image half renders the full grid.
        assert_eq!(grid[0].cells.len(), 13);
    }

    #[test]
    fn truecolor_and_256_color_forms_are_read() {
        let grid = parse_grid(b"\x1b[38;2;1;2;3mA\x1b[48;5;200mB\x1b[0m\n");
        assert_eq!(grid[0].cells[0].style.fg, Color::Rgb(1, 2, 3));
        assert_eq!(grid[0].cells[1].style.bg, Color::Indexed(200));
    }
}
