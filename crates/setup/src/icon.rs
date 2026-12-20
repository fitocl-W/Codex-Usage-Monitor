//! Export-CodexUsageShortcutIcon: the Codex Store logo as a black, single-image
//! PNG-in-ICO file.

use std::fs;
use std::io::{BufReader, Cursor};
use std::path::Path;

/// An icon file shorter than this is treated as broken (as in the script).
pub(crate) const MIN_ICON_LEN: u64 = 100;

/// True if `path` is a file of at least `MIN_ICON_LEN` bytes.
pub(crate) fn is_usable_icon(path: &Path) -> bool {
    fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() >= MIN_ICON_LEN)
}

/// Convert the PNG at `source` into `destination`. Returns false (and leaves
/// `destination` alone) when the source is missing, not a PNG, not square, or
/// outside 16..=256 pixels.
pub(crate) fn export_shortcut_icon(source: &Path, destination: &Path) -> bool {
    if !source.is_file() {
        return false;
    }
    let Some(ico) = fs::read(source).ok().and_then(|bytes| black_icon(&bytes)) else {
        return false;
    };
    if (ico.len() as u64) < MIN_ICON_LEN {
        return false;
    }
    if let Some(directory) = destination.parent() {
        if fs::create_dir_all(directory).is_err() {
            return false;
        }
    }
    let mut temporary = destination.as_os_str().to_owned();
    temporary.push(format!(".{}.tmp", std::process::id()));
    let temporary = Path::new(&temporary);
    let written = fs::write(temporary, &ico).is_ok() && fs::rename(temporary, destination).is_ok();
    let _ = fs::remove_file(temporary);
    written
}

/// The ICO bytes for a PNG: keep the alpha channel, force every colour to black.
/// The unplated Store asset can otherwise be a white glyph.
pub(crate) fn black_icon(png_bytes: &[u8]) -> Option<Vec<u8>> {
    let mut decoder = png::Decoder::new(BufReader::new(Cursor::new(png_bytes)));
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder.read_info().ok()?;
    let (width, height) = (reader.info().width, reader.info().height);
    if width != height || !(16..=256).contains(&width) {
        return None;
    }
    let mut pixels = vec![0; reader.output_buffer_size()?];
    let frame = reader.next_frame(&mut pixels).ok()?;
    if frame.bit_depth != png::BitDepth::Eight || frame.width != width || frame.height != height {
        return None;
    }
    let channels = match frame.color_type {
        png::ColorType::Grayscale | png::ColorType::Indexed => 1,
        png::ColorType::GrayscaleAlpha => 2,
        png::ColorType::Rgb => 3,
        png::ColorType::Rgba => 4,
    };
    let has_alpha = channels == 2 || channels == 4;
    let mut rgba = Vec::with_capacity(width as usize * height as usize * 4);
    for row in pixels[..frame.buffer_size()].chunks_exact(frame.line_size) {
        for pixel in row[..width as usize * channels].chunks_exact(channels) {
            let alpha = if has_alpha { pixel[channels - 1] } else { 255 };
            rgba.extend_from_slice(&[0, 0, 0, alpha]);
        }
    }

    let mut png_out = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut png_out, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().ok()?;
        writer.write_image_data(&rgba).ok()?;
        writer.finish().ok()?;
    }

    // ICONDIR + one ICONDIRENTRY (22 bytes), then the PNG itself.
    let size_byte = |n: u32| if n == 256 { 0 } else { n as u8 };
    let mut ico = Vec::with_capacity(22 + png_out.len());
    ico.extend_from_slice(&0u16.to_le_bytes()); // reserved
    ico.extend_from_slice(&1u16.to_le_bytes()); // type: icon
    ico.extend_from_slice(&1u16.to_le_bytes()); // image count
    ico.push(size_byte(width));
    ico.push(size_byte(height));
    ico.push(0); // palette size
    ico.push(0); // reserved
    ico.extend_from_slice(&1u16.to_le_bytes()); // colour planes
    ico.extend_from_slice(&32u16.to_le_bytes()); // bits per pixel
    ico.extend_from_slice(&(png_out.len() as u32).to_le_bytes());
    ico.extend_from_slice(&22u32.to_le_bytes()); // image offset
    ico.extend_from_slice(&png_out);
    Some(ico)
}
