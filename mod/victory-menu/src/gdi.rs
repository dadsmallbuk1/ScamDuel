//! Atlases from the fonts installed with Windows, rasterised by GDI at run
//! time (`GetGlyphOutlineW`, 65 levels of grey). Nothing of a font is in
//! the repository or the build: the faces are looked up by name on the
//! player's system, and GDI's font mapper substitutes one it has if a name
//! is missing.

use windows_sys::Win32::Graphics::Gdi::{
    ANTIALIASED_QUALITY, CLIP_DEFAULT_PRECIS, CreateCompatibleDC, CreateFontW, DEFAULT_CHARSET,
    DEFAULT_PITCH, DeleteDC, DeleteObject, FIXED, FW_NORMAL, FW_SEMIBOLD,
    GGO_GRAY8_BITMAP, GLYPHMETRICS, GetGlyphOutlineW, GetTextMetricsW, MAT2, OUT_TT_PRECIS,
    SelectObject, TEXTMETRICW,
};

use crate::font::{Atlas, Face, FontSource, Glyph};

/// GDI's error return.
const GDI_ERROR: u32 = u32::MAX;

/// The faces by name: Arial Black for the banner (the heavy poster face
/// closest to the title's own on Windows), Segoe UI for the rows (both
/// installed with Windows 10 and 11).
pub struct Gdi;

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

impl FontSource for Gdi {
    fn atlas(&self, face: Face, px: u32) -> Atlas {
        let (name, weight) = match face {
            Face::Script => ("Arial Black", FW_NORMAL),
            Face::Body => ("Segoe UI", FW_NORMAL),
            Face::Bold => ("Segoe UI Semibold", FW_SEMIBOLD),
        };
        made(name, weight as i32, px).unwrap_or_else(|| crate::font::Dots.atlas(face, px))
    }
}

/// Rasterising at twice the size and averaging the coverage back down
/// gives the glyphs real anti-aliasing: GDI's own 6-bit coverage at the
/// final size still looks stepped on thin stems.
const SS: u32 = 2;

/// `name` at `px` pixels of em height, or `None` if GDI made nothing.
fn made(name: &str, weight: i32, px: u32) -> Option<Atlas> {
    let name = wide(name);
    let identity = MAT2 {
        eM11: FIXED { fract: 0, value: 1 },
        eM12: FIXED { fract: 0, value: 0 },
        eM21: FIXED { fract: 0, value: 0 },
        eM22: FIXED { fract: 0, value: 1 },
    };
    // SAFETY: plain GDI object creation and queries on a memory DC of our
    // own; every buffer is as large as GDI said; all objects are freed.
    unsafe {
        let dc = CreateCompatibleDC(std::ptr::null_mut());
        if dc.is_null() {
            return None;
        }
        // A negative height asks for the em (character) height; twice it
        // for the supersampled pass.
        let font = CreateFontW(
            -((px * SS) as i32),
            0,
            0,
            0,
            weight,
            0,
            0,
            0,
            DEFAULT_CHARSET as u32,
            OUT_TT_PRECIS as u32,
            CLIP_DEFAULT_PRECIS as u32,
            ANTIALIASED_QUALITY as u32,
            DEFAULT_PITCH as u32,
            name.as_ptr(),
        );
        if font.is_null() {
            DeleteDC(dc);
            return None;
        }
        let old = SelectObject(dc, font);
        let mut metrics: TEXTMETRICW = std::mem::zeroed();
        GetTextMetricsW(dc, &mut metrics);
        let mut glyphs = Vec::with_capacity(95);
        for c in 32u32..=126 {
            let mut gm: GLYPHMETRICS = std::mem::zeroed();
            let size = GetGlyphOutlineW(
                dc,
                c,
                GGO_GRAY8_BITMAP,
                &mut gm,
                0,
                std::ptr::null_mut(),
                &identity,
            );
            if size == GDI_ERROR {
                glyphs.push(Glyph::default());
                continue;
            }
            let (w, h) = (gm.gmBlackBoxX.max(0) as u32, gm.gmBlackBoxY.max(0) as u32);
            let mut alpha = Vec::new();
            if size > 0 && w > 0 && h > 0 {
                let mut raw = vec![0u8; size as usize];
                GetGlyphOutlineW(
                    dc,
                    c,
                    GGO_GRAY8_BITMAP,
                    &mut gm,
                    size,
                    raw.as_mut_ptr().cast(),
                    &identity,
                );
                // Rows of one byte a pixel, 0 to 64, each padded to four
                // bytes; every SS by SS block averages back to one.
                let pitch = w.next_multiple_of(4) as usize;
                let (ow, oh) = (w.div_ceil(SS) as usize, h.div_ceil(SS) as usize);
                alpha = Vec::with_capacity(ow * oh);
                for oy in 0..oh {
                    for ox in 0..ow {
                        let mut sum = 0u32;
                        let mut n = 0u32;
                        for dy in 0..SS as usize {
                            for dx in 0..SS as usize {
                                let (sx, sy) = (ox * SS as usize + dx, oy * SS as usize + dy);
                                if sx < w as usize && sy < h as usize {
                                    sum += u32::from(raw[sy * pitch + sx]);
                                    n += 1;
                                }
                            }
                        }
                        alpha.push((sum * 255 / 64 / n.max(1)) as u8);
                    }
                }
            }
            let blank = alpha.is_empty();
            let back = |v: i32| (v as i64 / i64::from(SS)) as i32;
            glyphs.push(Glyph {
                width: if blank { 0 } else { w.div_ceil(SS) },
                height: if blank { 0 } else { h.div_ceil(SS) },
                left: back(gm.gmptGlyphOrigin.x),
                top: back(gm.gmptGlyphOrigin.y),
                advance: back(i32::from(gm.gmCellIncX)),
                alpha,
            });
        }
        SelectObject(dc, old);
        DeleteObject(font);
        DeleteDC(dc);
        if glyphs.iter().all(|g| g.alpha.is_empty()) {
            return None;
        }
        Some(Atlas {
            glyphs,
            ascent: metrics.tmAscent / SS as i32,
            descent: metrics.tmDescent / SS as i32,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn system_fonts_give_glyphs() {
        let a = Gdi.atlas(Face::Body, 22);
        assert_eq!(a.glyphs.len(), 95);
        let g = a.glyph('W').unwrap();
        assert!(g.width > 4 && g.height > 4 && g.alpha.contains(&255));
        assert!(a.measure("VIctory") > 40);
        assert!(a.glyph(' ').unwrap().advance > 0);
    }
}
