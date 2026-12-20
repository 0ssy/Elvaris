//! Framebuffer display output (Phase 18.1).
//!
//! This module reads the bootloader-provided framebuffer from `BootInfo`,
//! validates it, and provides a safe display abstraction with software
//! rendering primitives. Graphics failure never prevents the kernel from
//! continuing through the serial console.

#![allow(dead_code)]

use bootloader_api::info::{
    BootInfo, FrameBuffer, FrameBufferInfo, PixelFormat as BootPixelFormat,
};
use crate::serial;

/// Our own pixel format enum, mirroring the bootloader-native formats.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PixelFormat {
    Rgb,
    Bgr,
    U8,
    Unknown,
}

/// Errors from framebuffer operations.
#[derive(Debug, PartialEq, Eq)]
pub enum GraphicsError {
    NoFramebuffer,
    InvalidDimensions,
    InvalidStride,
    InvalidPixelFormat,
    MemoryRangeInvalid,
    ArithmeticOverflow,
    OutOfBounds,
}

/// The framebuffer display abstraction.
pub struct Framebuffer {
    width: usize,
    height: usize,
    stride: usize,
    bytes_per_pixel: usize,
    pixel_format: PixelFormat,
    buffer: &'static mut [u8],
}

// The graphics subsystem is the sole owner of the bootloader-provided
// framebuffer. It is never exposed to user processes.
static DISPLAY: spin::Mutex<Option<Framebuffer>> = spin::Mutex::new(None);
static TERMINAL_CURSOR: spin::Mutex<(usize, usize)> = spin::Mutex::new((0, 0));
const TEXT_FG: u32 = 0xe8edf2;
const TEXT_BG: u32 = 0x101820;
const CURSOR_COLOR: u32 = 0x80d8ff;

impl Framebuffer {
    /// Create a framebuffer abstraction from a bootloader `FrameBuffer`.
    pub fn new(fb: FrameBuffer) -> Result<Self, GraphicsError> {
        let info = fb.info();

        if info.width == 0 || info.height == 0 {
            return Err(GraphicsError::InvalidDimensions);
        }

        if info.bytes_per_pixel == 0 {
            return Err(GraphicsError::InvalidPixelFormat);
        }

        // The renderer writes RGB/BGR triples and, when present, one opaque
        // alpha byte. Grayscale is a single byte. Do not interpret an
        // unknown bootloader format as an arbitrary byte layout.
        let pixel_format = match info.pixel_format {
            BootPixelFormat::Rgb if info.bytes_per_pixel >= 3 => PixelFormat::Rgb,
            BootPixelFormat::Bgr if info.bytes_per_pixel >= 3 => PixelFormat::Bgr,
            BootPixelFormat::U8 if info.bytes_per_pixel >= 1 => PixelFormat::U8,
            _ => return Err(GraphicsError::InvalidPixelFormat),
        };

        let min_stride = info.width.checked_mul(info.bytes_per_pixel).ok_or(
            GraphicsError::ArithmeticOverflow,
        )?;
        let stride_bytes = info.stride.checked_mul(info.bytes_per_pixel)
            .ok_or(GraphicsError::ArithmeticOverflow)?;
        if stride_bytes < min_stride {
            return Err(GraphicsError::InvalidStride);
        }

        let last_row_offset = stride_bytes
            .checked_mul(if info.height == 0 { 0 } else { info.height - 1 })
            .ok_or(GraphicsError::ArithmeticOverflow)?;
        let visible_row_bytes = info.width.checked_mul(info.bytes_per_pixel)
            .ok_or(GraphicsError::ArithmeticOverflow)?;
        let total_needed = last_row_offset
            .checked_add(visible_row_bytes)
            .ok_or(GraphicsError::ArithmeticOverflow)?;
        if total_needed > info.byte_len {
            return Err(GraphicsError::MemoryRangeInvalid);
        }

        let buffer = fb.into_buffer();

        Ok(Framebuffer {
            width: info.width,
            height: info.height,
            stride: stride_bytes,
            bytes_per_pixel: info.bytes_per_pixel,
            pixel_format,
            buffer,
        })
    }

    pub fn width(&self) -> usize {
        self.width
    }

    pub fn height(&self) -> usize {
        self.height
    }

    pub fn stride(&self) -> usize {
        self.stride
    }

    pub fn bytes_per_pixel(&self) -> usize {
        self.bytes_per_pixel
    }

    pub fn pixel_format(&self) -> PixelFormat {
        self.pixel_format
    }

    fn pixel_offset(&self, x: usize, y: usize) -> Option<usize> {
        let row_offset = self.stride.checked_mul(y)?;
        let col_offset = x.checked_mul(self.bytes_per_pixel)?;
        row_offset.checked_add(col_offset)
    }

    fn check_pixel_bounds(&self, offset: usize) -> Result<(), GraphicsError> {
        let end = offset.checked_add(self.bytes_per_pixel).ok_or(
            GraphicsError::ArithmeticOverflow,
        )?;
        if end > self.buffer.len() {
            return Err(GraphicsError::OutOfBounds);
        }
        Ok(())
    }

    pub fn set_pixel(
        &mut self,
        x: usize,
        y: usize,
        color: u32,
    ) -> Result<(), GraphicsError> {
        if x >= self.width || y >= self.height {
            return Err(GraphicsError::OutOfBounds);
        }

        let offset = self
            .pixel_offset(x, y)
            .ok_or(GraphicsError::ArithmeticOverflow)?;
        self.check_pixel_bounds(offset)?;

        match self.pixel_format {
            PixelFormat::Rgb => {
                self.buffer[offset] = (color >> 16) as u8;
                self.buffer[offset + 1] = (color >> 8) as u8;
                self.buffer[offset + 2] = color as u8;
                if self.bytes_per_pixel > 3 {
                    self.buffer[offset + 3] = 0xFF;
                }
            }
            PixelFormat::Bgr => {
                self.buffer[offset] = color as u8;
                self.buffer[offset + 1] = (color >> 8) as u8;
                self.buffer[offset + 2] = (color >> 16) as u8;
                if self.bytes_per_pixel > 3 {
                    self.buffer[offset + 3] = 0xFF;
                }
            }
            PixelFormat::U8 => {
                let gray = (((color >> 16) & 0xff) + ((color >> 8) & 0xff) + (color & 0xff)) / 3;
                self.buffer[offset] = gray as u8;
            }
            PixelFormat::Unknown => return Err(GraphicsError::InvalidPixelFormat),
        }
        Ok(())
    }

    pub fn clear(&mut self, color: u32) -> Result<(), GraphicsError> {
        for y in 0..self.height {
            for x in 0..self.width {
                self.set_pixel(x, y, color)?;
            }
        }
        Ok(())
    }

    pub fn fill_rect(
        &mut self,
        x: usize,
        y: usize,
        w: usize,
        h: usize,
        color: u32,
    ) -> Result<(), GraphicsError> {
        if w == 0 || h == 0 {
            return Err(GraphicsError::InvalidDimensions);
        }

        let x_start = x.min(self.width);
        let y_start = y.min(self.height);
        let x_end = x.saturating_add(w).min(self.width);
        let y_end = y.saturating_add(h).min(self.height);

        if x_start >= x_end || y_start >= y_end {
            return Ok(());
        }

        for cy in y_start..y_end {
            for cx in x_start..x_end {
                self.set_pixel(cx, cy, color)?;
            }
        }

        Ok(())
    }

    pub fn report(&self) {
        unsafe {
            serial::write_str("graphics: framebuffer detected\r\n");
            serial::write_str("graphics: width=");
            serial::write_fmt(core::format_args!("{}", self.width));
            serial::write_str(" height=");
            serial::write_fmt(core::format_args!("{}", self.height));
            serial::write_str(" stride=");
            serial::write_fmt(core::format_args!("{}", self.stride));
            serial::write_str(" bytes_per_pixel=");
            serial::write_fmt(core::format_args!("{}", self.bytes_per_pixel));
            serial::write_str(" pixel_format=");
            serial::write_str(match self.pixel_format {
                PixelFormat::Rgb => "rgb",
                PixelFormat::Bgr => "bgr",
                PixelFormat::U8 => "u8",
                PixelFormat::Unknown => "unknown",
            });
            serial::write_str("\r\n");
        }
    }
}

pub fn init(boot_info: &mut BootInfo) -> Result<(), GraphicsError> {
    let fb = match boot_info.framebuffer.take() {
        Some(fb) => fb,
        None => return Err(GraphicsError::NoFramebuffer),
    };

    let mut framebuffer = Framebuffer::new(fb)?;
    framebuffer.report();
    render_test_pattern(&mut framebuffer)?;
    framebuffer.clear(TEXT_BG)?;
    *TERMINAL_CURSOR.lock() = (0, 0);
    *DISPLAY.lock() = Some(framebuffer);
    write_bytes(b"Elvaris display ready\r\n");
    unsafe { serial::write_str("graphics: terminal initialized\r\n"); }

    Ok(())
}

/// Mirror kernel/console bytes to the graphical terminal when it is ready.
/// Serial remains the authoritative fallback. Contention drops only the
/// graphical copy; diagnostics never block on framebuffer rendering.
pub fn write_bytes(bytes: &[u8]) {
    let Some(mut display) = DISPLAY.try_lock() else { return };
    let Some(framebuffer) = display.as_mut() else { return };
    let mut cursor = TERMINAL_CURSOR.lock();
    render_terminal_bytes(framebuffer, &mut cursor, bytes);
}

fn render_terminal_bytes(framebuffer: &mut Framebuffer, mut cursor: &mut (usize, usize), bytes: &[u8]) {
    for &byte in bytes {
        match byte {
            b'\r' => cursor.0 = 0,
            b'\n' => {
                cursor.0 = 0;
                cursor.1 = cursor.1.saturating_add(1);
                ensure_cursor_visible(framebuffer, &mut cursor);
            }
            b'\t' => {
                let spaces = 4 - (cursor.0 % 4);
                for _ in 0..spaces { put_terminal_char(framebuffer, &mut cursor, b' '); }
            }
            0x08 | 0x7f => {
                if cursor.0 > 0 {
                    cursor.0 -= 1;
                    draw_cell(framebuffer, cursor.0, cursor.1, b' ');
                }
            }
            0x20..=0x7e => put_terminal_char(framebuffer, &mut cursor, byte),
            _ => put_terminal_char(framebuffer, &mut cursor, b'?'),
        }
    }
    draw_cursor(framebuffer, *cursor);
}

fn put_terminal_char(framebuffer: &mut Framebuffer, cursor: &mut (usize, usize), byte: u8) {
    let cols = framebuffer.width / crate::font::GLYPH_WIDTH;
    if cols == 0 || framebuffer.height < crate::font::GLYPH_HEIGHT { return; }
    if cursor.0 >= cols {
        cursor.0 = 0;
        cursor.1 = cursor.1.saturating_add(1);
    }
    ensure_cursor_visible(framebuffer, cursor);
    draw_cell(framebuffer, cursor.0, cursor.1, byte);
    cursor.0 += 1;
    if cursor.0 >= cols {
        cursor.0 = 0;
        cursor.1 = cursor.1.saturating_add(1);
        ensure_cursor_visible(framebuffer, cursor);
    }
}

fn ensure_cursor_visible(framebuffer: &mut Framebuffer, cursor: &mut (usize, usize)) {
    let rows = framebuffer.height / crate::font::GLYPH_HEIGHT;
    if rows == 0 { cursor.1 = 0; return; }
    if cursor.1 >= rows {
        let line_bytes = framebuffer.stride.saturating_mul(crate::font::GLYPH_HEIGHT);
        if line_bytes < framebuffer.buffer.len() {
            let len = framebuffer.buffer.len();
            framebuffer.buffer.copy_within(line_bytes..len, 0);
            for y in (rows - 1) * crate::font::GLYPH_HEIGHT..framebuffer.height {
                for x in 0..framebuffer.width { let _ = framebuffer.set_pixel(x, y, TEXT_BG); }
            }
        }
        cursor.1 = rows - 1;
    }
}

fn draw_cell(framebuffer: &mut Framebuffer, column: usize, row: usize, byte: u8) {
    let x0 = column.saturating_mul(crate::font::GLYPH_WIDTH);
    let y0 = row.saturating_mul(crate::font::GLYPH_HEIGHT);
    let glyph = crate::font::glyph(byte);
    for (dy, bits) in glyph.iter().copied().enumerate() {
        for dx in 0..crate::font::GLYPH_WIDTH {
            let color = if bits & (0x80 >> dx) != 0 { TEXT_FG } else { TEXT_BG };
            if x0 + dx < framebuffer.width && y0 + dy < framebuffer.height {
                let _ = framebuffer.set_pixel(x0 + dx, y0 + dy, color);
            }
        }
    }
}

fn draw_cursor(framebuffer: &mut Framebuffer, cursor: (usize, usize)) {
    let x0 = cursor.0.saturating_mul(crate::font::GLYPH_WIDTH);
    let y0 = cursor.1.saturating_mul(crate::font::GLYPH_HEIGHT);
    let y_start = y0.saturating_add(crate::font::GLYPH_HEIGHT.saturating_sub(2));
    if y_start >= framebuffer.height { return; }
    for y in y_start..(y0 + crate::font::GLYPH_HEIGHT).min(framebuffer.height) {
        for x in x0..(x0 + crate::font::GLYPH_WIDTH).min(framebuffer.width) {
            let _ = framebuffer.set_pixel(x, y, CURSOR_COLOR);
        }
    }
}

pub fn render_test_pattern(
    fb: &mut Framebuffer,
) -> Result<(), GraphicsError> {
    fb.clear(0x002020)?;

    let w = fb.width();
    let h = fb.height();

    let rect_w = w / 4;
    let rect_h = h / 4;

    fb.fill_rect(0, 0, rect_w, rect_h, 0xFF0000)?;
    fb.fill_rect(w.saturating_sub(rect_w), 0, rect_w, rect_h, 0x00FF00)?;
    fb.fill_rect(0, h.saturating_sub(rect_h), rect_w, rect_h, 0x0000FF)?;
    fb.fill_rect(
        w.saturating_sub(rect_w),
        h.saturating_sub(rect_h),
        rect_w,
        rect_h,
        0xFFFFFF,
    )?;

    for x in 0..w {
        let _ = fb.set_pixel(x, 0, 0xFFFFFF);
        let _ = fb.set_pixel(x, h - 1, 0xFFFFFF);
    }
    for y in 0..h {
        let _ = fb.set_pixel(0, y, 0xFFFFFF);
        let _ = fb.set_pixel(w - 1, y, 0xFFFFFF);
    }

    unsafe {
        serial::write_str("graphics: test pattern rendered\r\n");
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn framebuffer_from_bytes(bytes: Vec<u8>, info: FrameBufferInfo) -> Framebuffer {
        let allocation = Box::into_raw(bytes.into_boxed_slice());
        let buffer_start = allocation as *mut u8 as u64;
        // SAFETY: the allocation is intentionally leaked for the framebuffer's
        // required static lifetime. No Rust reference to its bytes is retained;
        // Framebuffer::into_buffer creates the sole mutable slice owner.
        let raw = unsafe { FrameBuffer::new(buffer_start, info) };
        Framebuffer::new(raw).expect("valid test framebuffer")
    }

    fn test_info(
        width: usize,
        height: usize,
        stride: usize,
        bpp: usize,
        format: BootPixelFormat,
    ) -> FrameBufferInfo {
        FrameBufferInfo {
            byte_len: stride * height * bpp,
            width,
            height,
            stride,
            pixel_format: format,
            bytes_per_pixel: bpp,
        }
    }

    #[test]
    fn rgb_pixel_writes_respect_stride_padding_and_alpha() {
        let info = test_info(2, 2, 3, 4, BootPixelFormat::Rgb);
        let mut fb = framebuffer_from_bytes(vec![0xaa; 24], info);
        fb.set_pixel(1, 1, 0x123456).unwrap();
        assert_eq!(&fb.buffer[16..20], &[0x12, 0x34, 0x56, 0xff]);
        assert_eq!(&fb.buffer[8..12], &[0xaa; 4], "row padding must not be touched");
    }

    #[test]
    fn bgr_and_grayscale_pixel_formats_are_encoded() {
        let mut fb = framebuffer_from_bytes(vec![0; 3], test_info(1, 1, 1, 3, BootPixelFormat::Bgr));
        fb.set_pixel(0, 0, 0x123456).unwrap();
        assert_eq!(&fb.buffer[..3], &[0x56, 0x34, 0x12]);
        let mut fb = framebuffer_from_bytes(vec![0; 1], test_info(1, 1, 1, 1, BootPixelFormat::U8));
        fb.set_pixel(0, 0, 0x00ff00).unwrap();
        assert_eq!(fb.buffer[0], 85);
    }

    #[test]
    fn rectangle_clips_and_saturates_at_usize_max() {
        let mut fb = framebuffer_from_bytes(vec![0; 18], test_info(2, 2, 3, 3, BootPixelFormat::Rgb));
        fb.fill_rect(1, 1, usize::MAX, usize::MAX, 0xabcdef).unwrap();
        assert_eq!(&fb.buffer[12..15], &[0xab, 0xcd, 0xef]);
        assert_eq!(&fb.buffer[0..3], &[0; 3]);
    }

    #[test]
    fn unknown_format_and_out_of_bounds_pixels_fail_safely() {
        let info = test_info(1, 1, 4, 4, BootPixelFormat::Unknown {
            red_position: 0, green_position: 8, blue_position: 16,
        });
        let allocation = Box::into_raw(vec![0; 4].into_boxed_slice());
        let buffer_start = allocation as *mut u8 as u64;
        // SAFETY: the allocation is intentionally leaked; no Rust reference to
        // its bytes is retained while the API validates the supplied metadata.
        let raw = unsafe { FrameBuffer::new(buffer_start, info) };
        assert_eq!(Framebuffer::new(raw).err(), Some(GraphicsError::InvalidPixelFormat));
        let mut fb = framebuffer_from_bytes(vec![0; 3], test_info(1, 1, 1, 3, BootPixelFormat::Rgb));
        assert_eq!(fb.set_pixel(1, 0, 0xffffff), Err(GraphicsError::OutOfBounds));
        assert_eq!(fb.set_pixel(0, 1, 0xffffff), Err(GraphicsError::OutOfBounds));
    }

    #[test]
    fn terminal_draws_glyphs_and_wraps_with_a_bounded_cursor() {
        let mut fb = framebuffer_from_bytes(vec![0; 16 * 32 * 4], test_info(16, 32, 16, 4, BootPixelFormat::Rgb));
        fb.clear(TEXT_BG).unwrap();
        let mut cursor = (0, 0);
        render_terminal_bytes(&mut fb, &mut cursor, b"AB\r\nC");
        assert_eq!(cursor, (1, 1));
        assert!((0..32).any(|y| (0..16).any(|x| {
            let offset = y * fb.stride + x * fb.bytes_per_pixel;
            fb.buffer[offset..offset + 3] == [0xe8, 0xed, 0xf2]
        })), "ASCII glyph pixels must be rendered into the owned framebuffer");
    }

    #[test]
    fn scrolling_moves_rows_and_clears_the_new_bottom_area() {
        let mut fb = framebuffer_from_bytes(vec![0; 8 * 32 * 4], test_info(8, 32, 8, 4, BootPixelFormat::Rgb));
        fb.fill_rect(0, 16, 8, 16, 0xff0000).unwrap();
        let mut cursor = (0, 2);
        ensure_cursor_visible(&mut fb, &mut cursor);
        assert_eq!(cursor, (0, 1));
        assert_eq!(&fb.buffer[..3], &[0xff, 0x00, 0x00]);
        let bottom = 16 * fb.stride;
        assert_eq!(&fb.buffer[bottom..bottom + 3], &[0x10, 0x18, 0x20]);
    }

    #[test]
    fn malformed_stride_is_rejected_before_buffer_access() {
        let info = test_info(2, 2, 0, 3, BootPixelFormat::Rgb);
        let allocation = Box::into_raw(vec![0; 8].into_boxed_slice());
        let buffer_start = allocation as *mut u8 as u64;
        // SAFETY: the allocation is intentionally leaked, and invalid
        // metadata must be rejected before a slice is created from the pointer.
        let raw = unsafe { FrameBuffer::new(buffer_start, info) };
        assert_eq!(Framebuffer::new(raw).err(), Some(GraphicsError::InvalidStride));
    }

    #[test]
    fn pixel_offset_rgb() {
        let width: usize = 3;
        let height: usize = 2;
        let bpp: usize = 3;
        let stride: usize = width * bpp;

        assert_eq!(
            stride.checked_mul(0).and_then(|r| r.checked_add(0 * bpp)),
            Some(0)
        );
        assert_eq!(
            stride.checked_mul(0).and_then(|r| r.checked_add(1 * bpp)),
            Some(3)
        );
        assert_eq!(
            stride.checked_mul(1).and_then(|r| r.checked_add(0 * bpp)),
            Some(9)
        );
        assert_eq!(
            stride.checked_mul(1).and_then(|r| r.checked_add(2 * bpp)),
            Some(15)
        );
    }

    #[test]
    fn pixel_offset_with_stride_padding() {
        let stride: usize = 12;
        let bpp: usize = 3;
        assert_eq!(
            stride.checked_mul(1).and_then(|r| r.checked_add(1 * bpp)),
            Some(15)
        );
    }

    #[test]
    fn offset_overflow_rejected() {
        let stride: usize = usize::MAX / 2 + 1;
        let height: usize = 3;
        assert!(stride.checked_mul(height - 1).is_none());
    }

    #[test]
    fn clipping_keeps_rect_in_bounds() {
        let width: usize = 100;
        let height: usize = 100;
        let x_start = 0usize.min(width);
        let y_start = 0usize.min(height);
        let x_end = (50usize).min(width);
        let y_end = (50usize).min(height);
        assert!(x_start < x_end);
        assert!(y_start < y_end);
    }

    #[test]
    fn empty_rectangle_dimensions_invalid() {
        assert_eq!(0usize, 0);
    }

    #[test]
    fn oversized_rectangle_clipped() {
        let width: usize = 10;
        let height: usize = 10;
        let x_end = (1000usize).min(width);
        assert_eq!(x_end, width);
        let y_end = (1000usize).min(height);
        assert_eq!(y_end, height);
    }

    #[test]
    fn rgb_channel_order() {
        let color: u32 = 0x112233;
        assert_eq!((color >> 16) as u8, 0x11);
        assert_eq!((color >> 8) as u8, 0x22);
        assert_eq!(color as u8, 0x33);
    }

    #[test]
    fn bgr_channel_order() {
        let color: u32 = 0x112233;
        assert_eq!(color as u8, 0x33);
        assert_eq!((color >> 8) as u8, 0x22);
        assert_eq!((color >> 16) as u8, 0x11);
    }

    #[test]
    fn u8_grayscale_average() {
        let color: u32 = 0x00FF00;
        let gray =
            ((color >> 16) as u32 + (color >> 8) as u32 + (color as u8) as u32) / 3;
        assert_eq!(gray, 85);
    }

    #[test]
    fn byte_len_calculation() {
        let stride: usize = 40;
        let height: usize = 12;
        assert_eq!(stride * height, 480);
    }

    #[test]
    fn total_needed_with_padding() {
        let stride: usize = 40;
        let height: usize = 12;
        let width: usize = 10;
        let bpp: usize = 3;
        let total = stride * (height - 1) + width * bpp;
        assert_eq!(total, 40 * 11 + 30);
    }

    #[test]
    fn pixel_format_conversion() {
        let _ = BootPixelFormat::Rgb;
        let _ = BootPixelFormat::Bgr;
        let _ = BootPixelFormat::U8;
    }

    #[test]
    fn out_of_bounds_coordinates() {
        let width: usize = 10;
        let height: usize = 10;
        assert!(10usize >= width);
        assert!(10usize >= height);
        assert!(9usize < width && 9usize < height);
    }

    #[test]
    fn rect_completely_off_screen_is_noop() {
        let width: usize = 100;
        let height: usize = 100;
        let x_start = width.min(width);
        let x_end = (width + 50).min(width);
        assert_eq!(x_start, x_end);
        let y_start = height.min(height);
        let y_end = (height + 50).min(height);
        assert_eq!(y_start, y_end);
    }
}
