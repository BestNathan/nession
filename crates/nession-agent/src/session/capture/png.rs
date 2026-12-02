//! The deterministic PNG renderer behind terminal Snapshots (#4860).
//!
//! One fixed layout, one bundled bitmap font, no browser, X server or GPU:
//! the Agent renders the same grid to the same PNG bytes on every host. Each
//! cell is 8×16 pixels; the 8×8 glyph is doubled vertically so a character
//! has the classic terminal shape. Wide characters occupy two cells and
//! their glyph is stretched horizontally; the second cell keeps the
//! character's background. Combining marks are part of the text half, not
//! independently rasterized, and are counted in `missing_glyphs` rather than
//! fabricated.
//!
//! The palette is fixed: a dark default background, a light default
//! foreground and the sixteen ANSI colours. Bold brightens a palette colour;
//! reverse swaps foreground and background; a known cursor is drawn as a
//! two-pixel underline in the cursor's cell.
//!
//! The renderer is a pure function of the parsed grid. PNG chunk order,
//! filter type (0 for every scanline) and zlib settings are fixed, so a test
//! can assert exact geometry and metadata without depending on a display.

use std::io::Write;

use font8x8::{UnicodeFonts, BASIC_FONTS, BLOCK_FONTS, BOX_FONTS};

use super::ansi::{Color, StyledRow};

/// The rendered bytes and the limitations the rasterizer had to apply.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RenderedPng {
    pub bytes: Vec<u8>,
    pub width_px: u32,
    pub height_px: u32,
    pub missing_glyphs: u32,
    pub unsupported_styles: u32,
}

const CELL_WIDTH_PX: u32 = 8;
const CELL_HEIGHT_PX: u32 = 16;

type Rgb = (u8, u8, u8);

const DEFAULT_FG: Rgb = (216, 222, 233);
const DEFAULT_BG: Rgb = (16, 20, 28);
const CURSOR: Rgb = (255, 255, 255);
const FALLBACK_GLYPH: char = '?';

/// The sixteen ANSI palette entries, dark then bright.
const PALETTE: [Rgb; 16] = [
    (0, 0, 0),
    (205, 49, 49),
    (13, 188, 121),
    (229, 229, 16),
    (36, 114, 200),
    (188, 63, 188),
    (17, 168, 205),
    (229, 229, 229),
    (102, 102, 102),
    (241, 76, 76),
    (35, 209, 139),
    (245, 245, 67),
    (59, 142, 234),
    (214, 112, 214),
    (41, 184, 219),
    (255, 255, 255),
];

fn palette(index: u8) -> Rgb {
    PALETTE
        .get(usize::from(index) % PALETTE.len())
        .copied()
        .unwrap_or(DEFAULT_FG)
}

/// The six levels of the 6×6×6 colour cube, indexed by step 0..=5.
fn cube_level(step: u8) -> u8 {
    match step {
        0 => 0,
        1 => 95,
        2 => 135,
        3 => 175,
        4 => 215,
        _ => 255,
    }
}

fn indexed_256(index: u8) -> Rgb {
    match index {
        0..=15 => palette(index),
        16..=231 => {
            let n = index - 16;
            (
                cube_level(n / 36),
                cube_level((n % 36) / 6),
                cube_level(n % 6),
            )
        }
        232..=255 => {
            let level = 8 + (index - 232) * 10;
            (level, level, level)
        }
    }
}

fn resolve(color: Color, bold: bool) -> Rgb {
    match color {
        Color::Default => DEFAULT_FG,
        Color::Indexed(index) => {
            // Bold is the classic bright-palette bit for the basic sixteen.
            let index = if bold && index < 8 { index + 8 } else { index };
            indexed_256(index)
        }
        Color::Rgb(r, g, b) => {
            if bold {
                (
                    r.saturating_add(40),
                    g.saturating_add(40),
                    b.saturating_add(40),
                )
            } else {
                (r, g, b)
            }
        }
    }
}

fn glyph(ch: char) -> Option<[u8; 8]> {
    BASIC_FONTS
        .get(ch)
        .or_else(|| BOX_FONTS.get(ch))
        .or_else(|| BLOCK_FONTS.get(ch))
}

/// Render one screen (the visible pane only) to PNG bytes.
///
/// `cursor` is a zero-based (column, row) inside the visible grid, or `None`
/// when the capture could not prove one.
pub(crate) fn render(
    screen: &[StyledRow],
    cols: u16,
    rows: u16,
    cursor: Option<(u16, u16)>,
) -> RenderedPng {
    let width_px = u32::from(cols) * CELL_WIDTH_PX;
    let height_px = u32::from(rows) * CELL_HEIGHT_PX;
    let mut pixels = vec![0u8; width_px as usize * height_px as usize * 3];
    let mut missing_glyphs = 0u32;
    let mut unsupported_styles = 0u32;

    let blank_cells = vec![
        super::ansi::Cell {
            text: " ".to_string(),
            width: 1,
            style: super::ansi::Style::default(),
        };
        usize::from(cols)
    ];

    for row_index in 0..rows {
        let cells = screen
            .get(usize::from(row_index))
            .map(|row| row.padded(cols))
            .unwrap_or_else(|| blank_cells.clone());
        let row_y = u32::from(row_index) * CELL_HEIGHT_PX;
        let mut column = 0u32;
        for cell in cells {
            let cell_width = u32::from(cell.width.max(1));
            if column + cell_width > u32::from(cols) {
                // tmux never places a wide glyph in the last column without
                // the room for it; truncating such a cell keeps the image
                // geometry exact instead of overflowing the grid.
                break;
            }
            if cell.style.unsupported() {
                unsupported_styles = unsupported_styles.saturating_add(1);
            }
            let mut fg = resolve(cell.style.fg, cell.style.bold);
            let mut bg = match cell.style.bg {
                Color::Default => DEFAULT_BG,
                other => resolve(other, cell.style.bold),
            };
            if cell.style.reverse {
                std::mem::swap(&mut fg, &mut bg);
            }
            if cell.style.hidden {
                fg = bg;
            }
            fill_rect(
                &mut pixels,
                width_px,
                column * CELL_WIDTH_PX,
                row_y,
                cell_width * CELL_WIDTH_PX,
                CELL_HEIGHT_PX,
                bg,
            );
            let mut chars = cell.text.chars();
            if let Some(base) = chars.next() {
                if base != ' ' {
                    match glyph(base) {
                        Some(bitmap) => draw_glyph(
                            &mut pixels,
                            width_px,
                            column * CELL_WIDTH_PX,
                            row_y,
                            cell_width,
                            bitmap,
                            fg,
                        ),
                        None => {
                            missing_glyphs = missing_glyphs.saturating_add(1);
                            if let Some(fallback) = glyph(FALLBACK_GLYPH) {
                                draw_glyph(
                                    &mut pixels,
                                    width_px,
                                    column * CELL_WIDTH_PX,
                                    row_y,
                                    cell_width,
                                    fallback,
                                    fg,
                                );
                            }
                        }
                    }
                }
                // Combining marks the font has no bitmap for are disclosed,
                // not silently dropped and not drawn as independent cells.
                for _ in chars {
                    missing_glyphs = missing_glyphs.saturating_add(1);
                }
            }
            column += cell_width;
        }
    }

    if let Some((cursor_col, cursor_row)) = cursor {
        if u32::from(cursor_col) < u32::from(cols) && u32::from(cursor_row) < u32::from(rows) {
            fill_rect(
                &mut pixels,
                width_px,
                u32::from(cursor_col) * CELL_WIDTH_PX,
                u32::from(cursor_row) * CELL_HEIGHT_PX + CELL_HEIGHT_PX - 2,
                CELL_WIDTH_PX,
                2,
                CURSOR,
            );
        }
    }

    RenderedPng {
        bytes: encode_png(width_px, height_px, &pixels),
        width_px,
        height_px,
        missing_glyphs,
        unsupported_styles,
    }
}

fn fill_rect(
    pixels: &mut [u8],
    image_width: u32,
    x: u32,
    y: u32,
    width: u32,
    height: u32,
    color: Rgb,
) {
    for row in y..y.saturating_add(height) {
        for column in x..x.saturating_add(width) {
            let offset = (row as usize * image_width as usize + column as usize) * 3;
            if let Some(pixel) = pixels.get_mut(offset..offset + 3) {
                pixel.copy_from_slice(&[color.0, color.1, color.2]);
            }
        }
    }
}

fn draw_glyph(
    pixels: &mut [u8],
    image_width: u32,
    x: u32,
    y: u32,
    cell_width: u32,
    bitmap: [u8; 8],
    color: Rgb,
) {
    for (&bits, glyph_y) in bitmap.iter().zip(0u32..) {
        for glyph_x in 0..8u32 {
            // font8x8 stores each row LSB-first: bit 0 is the leftmost pixel.
            if bits & (1 << glyph_x) == 0 {
                continue;
            }
            for stretch_y in 0..2u32 {
                for stretch_x in 0..cell_width {
                    let px = x + glyph_x * cell_width + stretch_x;
                    let py = y + glyph_y * 2 + stretch_y;
                    let offset = (py as usize * image_width as usize + px as usize) * 3;
                    if let Some(pixel) = pixels.get_mut(offset..offset + 3) {
                        pixel.copy_from_slice(&[color.0, color.1, color.2]);
                    }
                }
            }
        }
    }
}

fn encode_png(width: u32, height: u32, rgb: &[u8]) -> Vec<u8> {
    let mut png = Vec::with_capacity(rgb.len() / 2 + 128);
    png.extend_from_slice(&[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]);

    let mut header = Vec::with_capacity(13);
    header.extend_from_slice(&width.to_be_bytes());
    header.extend_from_slice(&height.to_be_bytes());
    header.extend_from_slice(&[8, 2, 0, 0, 0]); // 8-bit RGB, deflate, filter 0, no interlace
    write_chunk(&mut png, *b"IHDR", &header);

    let row_bytes = width as usize * 3;
    let mut raw = Vec::with_capacity((row_bytes + 1) * height as usize);
    if row_bytes > 0 {
        for row in rgb.chunks(row_bytes) {
            raw.push(0); // filter type 0 (None) for every scanline
            raw.extend_from_slice(row);
        }
    }
    let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    // Writing into a Vec cannot fail; the fallback keeps the function total
    // without pretending an empty image is a success.
    let compressed = encoder
        .write_all(&raw)
        .and_then(|()| encoder.finish())
        .unwrap_or_default();
    write_chunk(&mut png, *b"IDAT", &compressed);
    write_chunk(&mut png, *b"IEND", &[]);
    png
}

fn write_chunk(out: &mut Vec<u8>, kind: [u8; 4], data: &[u8]) {
    out.extend_from_slice(&u32::try_from(data.len()).unwrap_or(u32::MAX).to_be_bytes());
    out.extend_from_slice(&kind);
    out.extend_from_slice(data);
    let mut crc_input = Vec::with_capacity(4 + data.len());
    crc_input.extend_from_slice(&kind);
    crc_input.extend_from_slice(data);
    out.extend_from_slice(&crc32(&crc_input).to_be_bytes());
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &byte in data {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            let mask = if crc & 1 != 0 { 0xEDB8_8320 } else { 0 };
            crc = (crc >> 1) ^ mask;
        }
    }
    !crc
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::capture::ansi::{parse_grid, Style};

    fn assert_png(structure: &[u8]) {
        assert_eq!(
            &structure[..8],
            &[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a],
            "PNG signature"
        );
    }

    #[test]
    fn the_rendered_png_has_the_requested_geometry_and_a_valid_chunk_layout() {
        let grid = parse_grid(b"AB\nCD\n");
        let rendered = render(&grid, 2, 2, None);
        assert_eq!(rendered.width_px, 16);
        assert_eq!(rendered.height_px, 32);
        assert_png(&rendered.bytes);
        // IHDR is the first chunk after the signature.
        assert_eq!(&rendered.bytes[12..16], b"IHDR");
        assert_eq!(
            u32::from_be_bytes(rendered.bytes[16..20].try_into().unwrap()),
            16
        );
        assert_eq!(
            u32::from_be_bytes(rendered.bytes[20..24].try_into().unwrap()),
            32
        );
        // The last twelve bytes are an empty IEND chunk.
        assert_eq!(
            &rendered.bytes[rendered.bytes.len() - 12..],
            b"\0\0\0\0IEND\xaeB`\x82"
        );
    }

    #[test]
    fn a_missing_bitmap_is_disclosed_and_the_cursor_is_drawn_only_when_known() {
        let grid = parse_grid("猫\n".as_bytes()); // no bitmap in the bundled sets
        let rendered = render(&grid, 2, 1, None);
        assert_eq!(rendered.width_px, 16);
        assert_eq!(rendered.missing_glyphs, 1);
        let with_cursor = render(&grid, 2, 1, Some((0, 0)));
        // The cursor changes pixels, not the declared geometry.
        assert_ne!(rendered.bytes, with_cursor.bytes);
        let out_of_range = render(&grid, 2, 1, Some((9, 9)));
        assert_eq!(rendered.bytes, out_of_range.bytes);
    }

    #[test]
    fn unsupported_styles_are_counted_not_fabricated() {
        let style = Style {
            underline: true,
            ..Default::default()
        };
        let row = StyledRow {
            cells: vec![super::super::ansi::Cell {
                text: "x".into(),
                width: 1,
                style,
            }],
        };
        let rendered = render(&[row], 1, 1, None);
        assert_eq!(rendered.unsupported_styles, 1);
    }

    #[test]
    fn rendering_is_deterministic() {
        let grid = parse_grid(b"\x1b[1;31mbold\x1b[0m plain\n");
        assert_eq!(
            render(&grid, 10, 1, Some((0, 0))),
            render(&grid, 10, 1, Some((0, 0)))
        );
    }
}
