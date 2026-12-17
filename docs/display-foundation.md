# Phase 13 — Display and Graphics Foundation

## Purpose and status

This document records the kernel-owned, software-rendered display path. It provides an optional framebuffer terminal; serial output remains available and remains the boot diagnostic fallback. This is not a desktop environment. The implementation is intended for the x86-64 bootloader-provided framebuffer path.

## Scope and non-goals

Included: framebuffer validation and ownership, RGB/BGR/grayscale pixel writes, clipping, an embedded fixed-size ASCII bitmap font, shell/kernel output mirroring, terminal cursor and line handling, wrapping, and scrolling. Explicitly deferred: windows, a window manager, desktop shell, compositor, application-controlled physical framebuffer access, GPU acceleration, graphics APIs, graphical login, persistent font loading, and non-ASCII text shaping.

## Ownership and data contract

The bootloader-provided framebuffer is taken from `BootInfo` once. `graphics::Framebuffer` owns the mutable slice for the rest of kernel lifetime and is held behind the graphics subsystem's private lock. No framebuffer pointer or writable mapping is returned through a syscall or user ABI. The process/application boundary therefore cannot write directly to physical display memory.

Metadata validation rejects zero dimensions, zero bytes-per-pixel, undersized stride, arithmetic overflow, insufficient backing length, and unsupported pixel formats before framebuffer access. The bootloader API reports stride as pixels per row; it is converted to byte stride with checked multiplication before row addressing. Visible row size, final-row offset, and final required byte count use checked arithmetic. RGB and BGR require at least three bytes per pixel; grayscale (`U8`) requires at least one. RGB/BGR use the first three channel bytes and set byte four opaque when present. Extra bytes are left untouched. Grayscale stores the arithmetic mean of the three color channels. Unknown channel layouts are rejected, not guessed.

Rectangles are clipped to the visible surface with saturating endpoint arithmetic. Individual pixel writes reject out-of-range coordinates. The display code only writes through the validated framebuffer slice; it does not independently map arbitrary physical addresses. A malformed/unavailable bootloader mapping cannot be repaired by this layer; the bootloader must provide a valid mapping as part of its framebuffer contract.

## Rendering and terminal behavior

The terminal uses a built-in 8×16 printable-ASCII glyph table generated from DejaVu Sans Mono. Bytes outside printable ASCII render as `?`. Glyphs use fixed foreground/background colors. Text output recognizes carriage return, line feed, tab stops every four columns, backspace/delete within the current line, automatic wrapping, and scrolling by one glyph row. The cursor is displayed as a two-pixel underline. Text rendering is clipped to complete cells within the framebuffer dimensions; too-small surfaces safely render no glyphs.

After initialization, writes through the kernel's serial byte/string/newline functions are mirrored to the terminal. COM1 output is emitted independently first and remains the authoritative fallback. Graphics writes use a nonblocking lock attempt: lock contention can omit a display copy but cannot block or suppress serial diagnostics. Initialization/validation errors are reported through serial and do not become a kernel panic. The display is optional and compiled out with `--no-default-features` for the OS image crate.

## Error behavior and invariants

- No framebuffer, malformed metadata, unsupported format, and arithmetic overflow return a `GraphicsError`; the caller retains serial operation.
- Invalid pixel coordinates return `OutOfBounds` without writing outside the validated buffer.
- Oversized rectangles clip; empty rectangles are rejected.
- Terminal writes never index a user-supplied buffer or change framebuffer ownership.
- Output lock contention drops only graphical mirroring; it does not wait on the renderer.
- The framebuffer remains kernel-owned; no application API provides direct physical access.
- Desktop/windowing work remains explicitly out of scope.

## Test mapping

`Kernel/src/graphics.rs` tests exercise actual buffer writes for RGB/BGR/grayscale channel ordering, padded stride, opaque alpha, unsupported format rejection, out-of-range writes, saturating rectangle clipping, malformed stride rejection, visible glyph output, terminal cursor/wrap/newline behavior, and scroll-row movement/clearing. `Kernel/src/font.rs` verifies glyph dimensions and fallback behavior.

Build checks:

```sh
cargo check -p kernel --bin kernel --target x86_64-unknown-none --features bare,graphics
cargo check -p os
cargo test -p kernel --lib --features graphics -- --test-threads=1
cargo build -p os
cargo test -p kernel --test boot -- --test-threads=1
```

The OS image crate enables its `graphics` feature by default; use `cargo build -p os --no-default-features` for a headless image. The repository's QEMU boot harness checks serial markers and successful boot. Visual confirmation of glyph appearance and pixel colors should use the QEMU graphical window at the configured framebuffer resolution; serial output alone is not proof of visual correctness.

## Known limitations and deferred work

The current bootloader API exposes a framebuffer slice but does not provide a recoverable mapping-error callback; invalid mapping cannot be probed safely in-kernel. Graphical output is a best-effort mirror of kernel serial output; it is not a process-owned TTY or an independent stdout/stderr endpoint. Lock contention may drop display bytes, while serial remains complete. The kernel does not currently implement a blinking cursor, Unicode, ANSI escape sequences, full terminal editing, or graphics output from user processes. QEMU visual inspection and the full repository QEMU suite remain validation steps for a release candidate; the host environment used during this change is ARM64 and does not include `qemu-system-x86_64`, so those runs must be completed on the project's x86-64/QEMU runner.

## Exit criteria mapping

| Criterion | Implementation/evidence |
|---|---|
| Framebuffer ownership documented | This contract; private owned framebuffer in `graphics.rs` |
| Supported formats tested | RGB, BGR and U8 buffer tests; unknown format rejected |
| Safe rendering primitives tested | Pixel, fill/clip, stride/padding and overflow-oriented tests |
| Text rendering works | Built-in 8×16 ASCII bitmap glyph renderer and buffer-level test |
| Scrolling/wrapping works | Terminal cursor and scroll tests |
| Shell output reaches display | Serial output mirror hook routes kernel console/shell output when graphics is initialized |
| Serial fallback works | Serial is emitted independently and graphics is optional |
| Display failure cannot prevent boot | `graphics::init` returns a diagnostic error; caller logs and continues |
| QEMU validation | Build and serial test commands above; visual QEMU inspection must be recorded on an x86-64 runner |
| Applications cannot modify physical framebuffer | No user API or raw framebuffer export exists |
| Desktop remains deferred | Explicitly excluded above |

## Font attribution

The glyph table is a rasterized derivative of DejaVu Sans Mono. The font is renamed for use as Elvaris's built-in ASCII bitmap table; the applicable upstream font notice and permission terms are preserved in `docs/licenses/dejavu-font-license.txt`.
