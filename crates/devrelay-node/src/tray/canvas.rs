use std::f32::consts::PI;
use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::null_mut;

use anyhow::{Result, ensure};
use relay_windows::wide;
use windows_sys::Win32::Foundation::RECT;
use windows_sys::Win32::Graphics::Gdi::*;

#[derive(Clone, Copy, PartialEq, Eq)]

pub struct Rgba {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Rgba {
    pub const fn rgb(hex: u32) -> Self {

        Self {
            r: ((hex >> 16) & 0xFF) as u8,
            g: ((hex >> 8) & 0xFF) as u8,
            b: (hex & 0xFF) as u8,
            a: 255,
        }
    }

    pub const fn alpha(hex: u32, a: u8) -> Self {

        Self {
            r: ((hex >> 16) & 0xFF) as u8,
            g: ((hex >> 8) & 0xFF) as u8,
            b: (hex & 0xFF) as u8,
            a,
        }
    }

    pub const fn colorref(self) -> u32 {

        (self.r as u32) | ((self.g as u32) << 8) | ((self.b as u32) << 16)
    }

    const fn with_alpha(self, cov: f32) -> Self {

        let alpha = ((self.a as f32) * cov).clamp(0.0, 255.0) as u8;

        Self { a: alpha, ..self }
    }
}

pub mod theme {

    use super::Rgba;

    pub const WIN_BG: Rgba = Rgba::rgb(0x141821);

    pub const WIN_BORDER: Rgba = Rgba::rgb(0x334155);

    pub const HDR_BG: Rgba = Rgba::rgb(0x191F2B);

    pub const FTR_BG: Rgba = Rgba::rgb(0x10131A);

    pub const DIVIDER: Rgba = Rgba::rgb(0x1E293B);

    pub const CARD_BG: Rgba = Rgba::rgb(0x1B212E);

    pub const CARD_BORDER: Rgba = Rgba::rgb(0x2B3548);

    pub const CARD_EDIT_BG: Rgba = Rgba::rgb(0x1E2534);

    pub const CARD_EDIT_BORDER: Rgba = Rgba::rgb(0x14B8A6);

    pub const ACTIVE_CARD_BG: Rgba = Rgba::rgb(0x112437);

    pub const ACTIVE_CARD_BORDER: Rgba = Rgba::rgb(0x1E4D73);

    pub const CODE_BOX_BG: Rgba = Rgba::rgb(0x0B1018);

    pub const PAIR_CARD_BG: Rgba = Rgba::rgb(0x261F18);

    pub const PAIR_CARD_BORDER: Rgba = Rgba::rgb(0x7C531A);

    pub const INPUT_BG: Rgba = Rgba::rgb(0x0F131A);

    pub const INPUT_BORDER: Rgba = Rgba::rgb(0x334155);

    pub const INPUT_HOVER: Rgba = Rgba::rgb(0x475569);

    pub const INPUT_FOCUS: Rgba = Rgba::rgb(0x14B8A6);

    pub const PILL_BG: Rgba = Rgba::rgb(0x232B3B);

    pub const SEG_TRACK_BG: Rgba = Rgba::rgb(0x0B0E14);

    pub const TEXT_MAIN: Rgba = Rgba::rgb(0xF1F5F9);

    pub const TEXT_SUB: Rgba = Rgba::rgb(0x94A3B8);

    pub const TEXT_MUTED: Rgba = Rgba::rgb(0x64748B);

    pub const TEXT_TEAL: Rgba = Rgba::rgb(0x2DD4BF);

    pub const TEXT_SKY: Rgba = Rgba::rgb(0x7DD3FC);

    pub const TEXT_AMBER: Rgba = Rgba::rgb(0xFCD34D);

    pub const TEXT_EMERALD: Rgba = Rgba::rgb(0x34D399);

    pub const TEXT_ROSE: Rgba = Rgba::rgb(0xFB7185);

    pub const WHITE: Rgba = Rgba::rgb(0xFFFFFF);

    pub const PRIMARY_BG: Rgba = Rgba::rgb(0x0D9488);

    pub const PRIMARY_HOVER: Rgba = Rgba::rgb(0x14B8A6);

    pub const PRIMARY_PRESS: Rgba = Rgba::rgb(0x0F766E);

    pub const PRIMARY_BORDER: Rgba = Rgba::rgb(0x14B8A6);

    pub const SECONDARY_BG: Rgba = Rgba::rgb(0x252D3D);

    pub const SECONDARY_HOVER: Rgba = Rgba::rgb(0x2F394D);

    pub const SECONDARY_PRESS: Rgba = Rgba::rgb(0x1F2634);

    pub const SECONDARY_BORDER: Rgba = Rgba::rgb(0x3B465E);

    pub const SECONDARY_TEXT: Rgba = Rgba::rgb(0xE2E8F0);

    pub const WARNING_BG: Rgba = Rgba::rgb(0x3A1D26);

    pub const WARNING_HOVER: Rgba = Rgba::rgb(0x4B2330);

    pub const WARNING_PRESS: Rgba = Rgba::rgb(0x31171F);

    pub const WARNING_BORDER: Rgba = Rgba::rgb(0x7F293A);

    pub const WARNING_TEXT: Rgba = Rgba::rgb(0xFECDD3);

    pub const SLOT_BG: Rgba = Rgba::rgb(0x161B26);

    pub const SLOT_HOVER_BG: Rgba = Rgba::rgb(0x16262E);

    pub const SLOT_BORDER: Rgba = Rgba::rgb(0x364156);
}

#[derive(Clone, Copy, PartialEq, Eq)]

pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    pub const fn new(x: i32, y: i32, w: i32, h: i32) -> Self {

        Self { x, y, w, h }
    }

    pub const fn right(self) -> i32 {

        self.x + self.w
    }

    pub const fn bottom(self) -> i32 {

        self.y + self.h
    }

    pub const fn contains(self, px: i32, py: i32) -> bool {

        px >= self.x && px < self.x + self.w && py >= self.y && py < self.y + self.h
    }

    pub const fn inset(self, dx: i32, dy: i32) -> Self {

        let w = self.w - dx * 2;

        let h = self.h - dy * 2;

        Self {
            x: self.x + dx,
            y: self.y + dy,
            w: if w > 0 { w } else { 0 },
            h: if h > 0 { h } else { 0 },
        }
    }

    pub const fn to_win(self) -> RECT {

        RECT {
            left:   self.x,
            top:    self.y,
            right:  self.x + self.w,
            bottom: self.y + self.h,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]

pub enum ButtonRole {
    Primary,
    Secondary,
    Warning,
}

#[derive(Clone, Copy, PartialEq, Eq)]

pub enum WidgetState {
    Normal,
    Hover,
    Pressed,
}

#[derive(Clone, Copy, PartialEq, Eq)]

pub enum Icon {
    FileText,
    ChevronDown,
    ChevronUp,
    Copy,
    Check,
    Stop,
    Link,
    Unlink,
    Edit,
    Trash,
    Plus,
    Activity,
    Server,
    Shield,
}

#[derive(Clone, Copy, PartialEq, Eq)]

pub enum FontRole {
    Sans,
    SansMedium,
    TitleBold,
    Mono,
    MonoMedium,
    MonoCode,
}

pub struct Fonts {
    sans:        HFONT,
    sans_medium: HFONT,
    title_bold:  HFONT,
    mono:        HFONT,
    mono_medium: HFONT,
    mono_code:   HFONT,
}

impl Drop for Fonts {
    fn drop(&mut self) {

        unsafe {

            for f in [
                self.sans,
                self.sans_medium,
                self.title_bold,
                self.mono,
                self.mono_medium,
                self.mono_code,
            ] {

                if !f.is_null() {

                    DeleteObject(f);
                }
            }
        }
    }
}

impl Fonts {
    pub fn new(scale: f64) -> Self {

        let make = |px: f64, weight: u32, face: &str| unsafe {

            CreateFontW(
                (-px * scale).round() as i32,
                0,
                0,
                0,
                weight as i32,
                0,
                0,
                0,
                DEFAULT_CHARSET.into(),
                0,
                0,
                CLEARTYPE_QUALITY.into(),
                0,
                wide(face).as_ptr(),
            )
        };

        Self {
            sans:        make(12.5, FW_NORMAL, "Microsoft YaHei UI"),
            sans_medium: make(12.5, FW_SEMIBOLD, "Microsoft YaHei UI"),
            title_bold:  make(13.5, FW_BOLD, "Microsoft YaHei UI"),
            mono:        make(12.0, FW_NORMAL, "Consolas"),
            mono_medium: make(12.5, FW_SEMIBOLD, "Consolas"),
            mono_code:   make(21.0, FW_BOLD, "Consolas"),
        }
    }

    pub fn get(&self, role: FontRole) -> HFONT {

        match role {
            FontRole::Sans => self.sans,
            FontRole::SansMedium => self.sans_medium,
            FontRole::TitleBold => self.title_bold,
            FontRole::Mono => self.mono,
            FontRole::MonoMedium => self.mono_medium,
            FontRole::MonoCode => self.mono_code,
        }
    }
}

pub struct Canvas {
    pub hdc:    HDC,
    bitmap:     HBITMAP,
    old_bitmap: HGDIOBJ,
    bits:       *mut u8,
    pub width:  i32,
    pub height: i32,
    pub scale:  f64,
    clip:       Rect,
    pub fonts:  Fonts,
}

impl Drop for Canvas {
    fn drop(&mut self) {

        unsafe {

            if !self.hdc.is_null() {

                SelectObject(self.hdc, self.old_bitmap);

                DeleteDC(self.hdc);
            }

            if !self.bitmap.is_null() {

                DeleteObject(self.bitmap);
            }
        }
    }
}

impl Canvas {
    pub fn new(width: i32, height: i32, scale: f64) -> Result<Self> {

        unsafe {

            let screen = GetDC(null_mut());

            let hdc = CreateCompatibleDC(screen);

            ReleaseDC(null_mut(), screen);

            ensure!(!hdc.is_null(), "无法创建绘图上下文");

            let info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: width,
                    biHeight: -height,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut bits: *mut c_void = null_mut();

            let bitmap = CreateDIBSection(hdc, &info, DIB_RGB_COLORS, &mut bits, null_mut(), 0);

            if bitmap.is_null() || bits.is_null() {

                DeleteDC(hdc);

                anyhow::bail!("无法分配双缓冲位图");
            }

            let old_bitmap = SelectObject(hdc, bitmap);

            SetBkMode(hdc, TRANSPARENT as i32);

            Ok(Self {
                hdc,
                bitmap,
                old_bitmap,
                bits: bits.cast(),
                width,
                height,
                scale,
                clip: Rect::new(0, 0, width, height),
                fonts: Fonts::new(scale),
            })
        }
    }

    pub fn px(&self, logical: f64) -> i32 {

        (logical * self.scale).round() as i32
    }

    pub fn set_clip(&mut self, rect: Rect) {

        let x0 = rect.x.clamp(0, self.width);

        let y0 = rect.y.clamp(0, self.height);

        let x1 = rect.right().clamp(x0, self.width);

        let y1 = rect.bottom().clamp(y0, self.height);

        self.clip = Rect::new(x0, y0, x1 - x0, y1 - y0);

        unsafe {

            SelectClipRgn(self.hdc, null_mut());

            IntersectClipRect(self.hdc, x0, y0, x1, y1);
        }
    }

    pub fn reset_clip(&mut self) {

        self.clip = Rect::new(0, 0, self.width, self.height);

        unsafe {

            SelectClipRgn(self.hdc, null_mut());
        }
    }

    fn pixels_mut(&mut self) -> &mut [u8] {

        unsafe {

            std::slice::from_raw_parts_mut(self.bits, (self.width * self.height * 4) as usize)
        }
    }

    #[inline]

    fn blend_pixel(&mut self, x: i32, y: i32, color: Rgba) {

        if color.a == 0 || !self.clip.contains(x, y) {

            return;
        }

        let idx = ((y * self.width + x) * 4) as usize;

        let buf = self.pixels_mut();

        if color.a == 255 {

            buf[idx] = color.b;

            buf[idx + 1] = color.g;

            buf[idx + 2] = color.r;

            buf[idx + 3] = 255;

            return;
        }

        let a = color.a as u32;

        let inv = 255 - a;

        buf[idx] = ((color.b as u32 * a + buf[idx] as u32 * inv + 127) / 255) as u8;

        buf[idx + 1] = ((color.g as u32 * a + buf[idx + 1] as u32 * inv + 127) / 255) as u8;

        buf[idx + 2] = ((color.r as u32 * a + buf[idx + 2] as u32 * inv + 127) / 255) as u8;

        buf[idx + 3] = 255;
    }

    pub fn clear(&mut self, color: Rgba) {

        let pixel = [color.b, color.g, color.r, 255];

        for chunk in self.pixels_mut().as_chunks_mut::<4>().0 {

            chunk.copy_from_slice(&pixel);
        }
    }

    pub fn fill_rect(&mut self, rect: Rect, color: Rgba) {

        let x0 = rect.x.max(self.clip.x);

        let y0 = rect.y.max(self.clip.y);

        let x1 = rect.right().min(self.clip.right());

        let y1 = rect.bottom().min(self.clip.bottom());

        if x1 <= x0 || y1 <= y0 {

            return;
        }

        if color.a == 255 {

            let stride = (self.width * 4) as usize;

            let pixel = [color.b, color.g, color.r, 255];

            let buf = self.pixels_mut();

            for y in y0..y1 {

                let row_start = y as usize * stride + (x0 as usize * 4);

                let row_end = y as usize * stride + (x1 as usize * 4);

                for chunk in buf[row_start..row_end].as_chunks_mut::<4>().0 {

                    chunk.copy_from_slice(&pixel);
                }
            }
        } else {

            for y in y0..y1 {

                for x in x0..x1 {

                    self.blend_pixel(x, y, color);
                }
            }
        }
    }

    pub fn hline(&mut self, x0: i32, x1: i32, y: i32, color: Rgba) {

        self.fill_rect(Rect::new(x0, y, x1 - x0, 1), color);
    }

    pub fn rrect(&mut self, rect: Rect, radius: f32, fill: Option<Rgba>, border: Option<(f32, Rgba)>) {

        if rect.w <= 0 || rect.h <= 0 {

            return;
        }

        let x0 = (rect.x - 1).max(self.clip.x);

        let y0 = (rect.y - 1).max(self.clip.y);

        let x1 = (rect.right() + 1).min(self.clip.right());

        let y1 = (rect.bottom() + 1).min(self.clip.bottom());

        let cx = rect.x as f32 + rect.w as f32 * 0.5;

        let cy = rect.y as f32 + rect.h as f32 * 0.5;

        let r = radius.min(rect.w as f32 * 0.5).min(rect.h as f32 * 0.5);

        let hx = rect.w as f32 * 0.5 - r;

        let hy = rect.h as f32 * 0.5 - r;

        for y in y0..y1 {

            let py = y as f32 + 0.5;

            let dy = (py - cy).abs() - hy;

            for x in x0..x1 {

                let px = x as f32 + 0.5;

                let dx = (px - cx).abs() - hx;

                let out_d = dx.max(0.0).hypot(dy.max(0.0));

                let in_d = dx.max(dy).min(0.0);

                let sdf = out_d + in_d - r;

                if let Some(bg) = fill {

                    let cov = (0.5 - sdf).clamp(0.0, 1.0);

                    if cov > 0.0 {

                        self.blend_pixel(x, y, bg.with_alpha(cov));
                    }
                }

                if let Some((bw, bc)) = border {

                    let ring_d = (sdf + bw * 0.5).abs() - bw * 0.5;

                    let cov = (0.5 - ring_d).clamp(0.0, 1.0);

                    if cov > 0.0 {

                        self.blend_pixel(x, y, bc.with_alpha(cov));
                    }
                }
            }
        }
    }

    pub fn dashed_rrect(&mut self, rect: Rect, radius: f32, fill: Rgba, border: Rgba, dash: f32, gap: f32) {

        self.rrect(rect, radius, Some(fill), None);

        if rect.w <= 0 || rect.h <= 0 {

            return;
        }

        let x0 = (rect.x - 1).max(self.clip.x);

        let y0 = (rect.y - 1).max(self.clip.y);

        let x1 = (rect.right() + 1).min(self.clip.right());

        let y1 = (rect.bottom() + 1).min(self.clip.bottom());

        let cx = rect.x as f32 + rect.w as f32 * 0.5;

        let cy = rect.y as f32 + rect.h as f32 * 0.5;

        let r = radius.min(rect.w as f32 * 0.5).min(rect.h as f32 * 0.5);

        let hx = rect.w as f32 * 0.5 - r;

        let hy = rect.h as f32 * 0.5 - r;

        let r_mid = (r - 0.5).max(0.5);

        let top_w = 2.0 * hx;

        let side_h = 2.0 * hy;

        let corner_arc = 0.5 * PI * r_mid;

        let perim = (2.0 * (top_w + side_h) + 2.0 * PI * r_mid).max(4.0);

        let raw_period = (dash + gap).max(2.0);

        let count = (perim / raw_period).round().max(4.0);

        let period = perim / count;

        let dash_len = period * (dash / raw_period);

        for y in y0..y1 {

            let py = y as f32 + 0.5;

            let rel_y = py - cy;

            let dy = rel_y.abs() - hy;

            for x in x0..x1 {

                let px = x as f32 + 0.5;

                let rel_x = px - cx;

                let dx = rel_x.abs() - hx;

                let out_d = dx.max(0.0).hypot(dy.max(0.0));

                let in_d = dx.max(dy).min(0.0);

                let sdf = out_d + in_d - r;

                let radial_d = (sdf + 0.55).abs() - 0.55;

                if radial_d >= 0.5 {

                    continue;
                }

                let along = if rel_x >= -hx && rel_x <= hx {

                    if rel_y <= 0.0 {

                        rel_x + hx
                    } else {

                        top_w + 2.0 * corner_arc + side_h + (hx - rel_x)
                    }
                } else if rel_y >= -hy && rel_y <= hy {

                    if rel_x >= 0.0 {

                        top_w + corner_arc + (rel_y + hy)
                    } else {

                        2.0 * top_w + 3.0 * corner_arc + side_h + (hy - rel_y)
                    }
                } else if rel_x > hx && rel_y < -hy {

                    let ux = rel_x - hx;

                    let uy = rel_y + hy;

                    top_w + r_mid * ux.atan2(-uy)
                } else if rel_x > hx {

                    let ux = rel_x - hx;

                    let uy = rel_y - hy;

                    top_w + corner_arc + side_h + r_mid * uy.atan2(ux)
                } else if rel_y > hy {

                    let ux = rel_x + hx;

                    let uy = rel_y - hy;

                    2.0 * top_w + 2.0 * corner_arc + side_h + r_mid * (-ux).atan2(uy)
                } else {

                    let ux = rel_x + hx;

                    let uy = rel_y + hy;

                    2.0 * top_w + 3.0 * corner_arc + 2.0 * side_h + r_mid * (-uy).atan2(-ux)
                };

                let phase = along.rem_euclid(period);

                let tang_d = (phase - dash_len * 0.5).abs() - dash_len * 0.5;

                let cov = (0.5 - radial_d.max(tang_d)).clamp(0.0, 1.0);

                if cov > 0.0 {

                    self.blend_pixel(x, y, border.with_alpha(cov));
                }
            }
        }
    }

    pub fn circle(&mut self, cx: f32, cy: f32, r: f32, color: Rgba) {

        let x0 = ((cx - r - 1.5).floor() as i32).max(self.clip.x);

        let y0 = ((cy - r - 1.5).floor() as i32).max(self.clip.y);

        let x1 = ((cx + r + 1.5).ceil() as i32).min(self.clip.right());

        let y1 = ((cy + r + 1.5).ceil() as i32).min(self.clip.bottom());

        for y in y0..y1 {

            let py = y as f32 + 0.5;

            for x in x0..x1 {

                let px = x as f32 + 0.5;

                let sdf = (px - cx).hypot(py - cy) - r;

                let cov = (0.5 - sdf).clamp(0.0, 1.0);

                if cov > 0.0 {

                    self.blend_pixel(x, y, color.with_alpha(cov));
                }
            }
        }
    }

    pub fn line(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, width: f32, color: Rgba) {

        let half = width * 0.5;

        let pad = half + 1.5;

        let min_x = ((x1.min(x2) - pad).floor() as i32).max(self.clip.x);

        let min_y = ((y1.min(y2) - pad).floor() as i32).max(self.clip.y);

        let max_x = ((x1.max(x2) + pad).ceil() as i32).min(self.clip.right());

        let max_y = ((y1.max(y2) + pad).ceil() as i32).min(self.clip.bottom());

        let vx = x2 - x1;

        let vy = y2 - y1;

        let len_sq = (vx * vx + vy * vy).max(1e-5);

        for y in min_y..max_y {

            let py = y as f32 + 0.5 - y1;

            for x in min_x..max_x {

                let px = x as f32 + 0.5 - x1;

                let t = ((px * vx + py * vy) / len_sq).clamp(0.0, 1.0);

                let dist = (px - vx * t).hypot(py - vy * t) - half;

                let cov = (0.5 - dist).clamp(0.0, 1.0);

                if cov > 0.0 {

                    self.blend_pixel(x, y, color.with_alpha(cov));
                }
            }
        }
    }

    pub fn arc(&mut self, center: (f32, f32), r: f32, angles: (f32, f32), width: f32, color: Rgba) {

        let (cx, cy) = center;

        let (start_rad, end_rad) = angles;

        let steps = 14;

        let mut prev_x = cx + r * start_rad.cos();

        let mut prev_y = cy + r * start_rad.sin();

        for i in 1..=steps {

            let t = i as f32 / steps as f32;

            let ang = start_rad + (end_rad - start_rad) * t;

            let nx = cx + r * ang.cos();

            let ny = cy + r * ang.sin();

            self.line(prev_x, prev_y, nx, ny, width, color);

            prev_x = nx;

            prev_y = ny;
        }
    }

    pub fn draw_brand_icon(&mut self, x: i32, y: i32, size: i32) {

        let s = size as f32 / 256.0;

        let map_rect = |lx: f32, ly: f32, lw: f32, lh: f32| {

            Rect::new(
                x + (lx * s).round() as i32,
                y + (ly * s).round() as i32,
                (lw * s).round().max(2.0) as i32,
                (lh * s).round().max(2.0) as i32,
            )
        };

        self.rrect(
            map_rect(20.0, 30.0, 148.0, 124.0),
            26.0 * s,
            Some(Rgba::rgb(0x334155)),
            None,
        );

        let pw = (12.0 * s).max(1.4);

        let ox = x as f32;

        let oy = y as f32;

        self.line(
            ox + 44.0 * s,
            oy + 56.0 * s,
            ox + 62.0 * s,
            oy + 72.0 * s,
            pw,
            Rgba::rgb(0x94A3B8),
        );

        self.line(
            ox + 62.0 * s,
            oy + 72.0 * s,
            ox + 44.0 * s,
            oy + 88.0 * s,
            pw,
            Rgba::rgb(0x94A3B8),
        );

        self.line(
            ox + 72.0 * s,
            oy + 88.0 * s,
            ox + 94.0 * s,
            oy + 88.0 * s,
            pw,
            Rgba::rgb(0x94A3B8),
        );

        self.rrect(
            map_rect(86.0, 98.0, 144.0, 110.0),
            22.0 * s,
            Some(Rgba::rgb(0x0D9488)),
            None,
        );

        self.rrect(
            map_rect(100.0, 112.0, 116.0, 82.0),
            12.0 * s,
            Some(Rgba::alpha(0xFFFFFF, 36)),
            None,
        );

        self.rrect(
            map_rect(72.0, 214.0, 172.0, 14.0),
            7.0 * s,
            Some(Rgba::rgb(0x2DD4BF)),
            None,
        );
    }

    pub fn draw_toggle(&mut self, rect: Rect, on: bool) {

        let r = rect.h as f32 * 0.5;

        let (bg, border) = if on {

            (theme::PRIMARY_BG, theme::PRIMARY_BORDER)
        } else {

            (theme::INPUT_BG, theme::SECONDARY_BORDER)
        };

        self.rrect(rect, r, Some(bg), Some((1.0, border)));

        let pad = (2.5 * self.scale as f32).max(2.0);

        let knob_r = (rect.h as f32 - pad * 2.0) * 0.5;

        let cy = rect.y as f32 + rect.h as f32 * 0.5;

        let cx = if on {

            rect.right() as f32 - pad - knob_r
        } else {

            rect.x as f32 + pad + knob_r
        };

        self.circle(cx, cy, knob_r, theme::WHITE);
    }

    pub fn draw_icon(&mut self, icon: Icon, cx: f32, cy: f32, size: f32, color: Rgba) {

        let u = size / 24.0;

        let sw = (1.9 * u).max(1.25);

        let mx = |vx: f32| cx + (vx - 12.0) * u;

        let my = |vy: f32| cy + (vy - 12.0) * u;

        match icon {
            Icon::Plus => {

                self.line(mx(12.0), my(5.0), mx(12.0), my(19.0), sw, color);

                self.line(mx(5.0), my(12.0), mx(19.0), my(12.0), sw, color);
            },
            Icon::ChevronDown => {

                self.line(mx(6.0), my(9.0), mx(12.0), my(15.0), sw, color);

                self.line(mx(12.0), my(15.0), mx(18.0), my(9.0), sw, color);
            },
            Icon::ChevronUp => {

                self.line(mx(6.0), my(15.0), mx(12.0), my(9.0), sw, color);

                self.line(mx(12.0), my(9.0), mx(18.0), my(15.0), sw, color);
            },
            Icon::Check => {

                self.line(mx(4.5), my(12.5), mx(9.5), my(17.5), sw * 1.1, color);

                self.line(mx(9.5), my(17.5), mx(19.5), my(6.5), sw * 1.1, color);
            },
            Icon::Copy => {

                let r1 = Rect::new(
                    mx(9.0).round() as i32,
                    my(9.0).round() as i32,
                    (12.0 * u).round() as i32,
                    (12.0 * u).round() as i32,
                );

                self.rrect(r1, 2.0 * u, None, Some((sw, color)));

                self.line(mx(5.5), my(15.0), mx(4.5), my(15.0), sw, color);

                self.line(mx(4.0), my(14.5), mx(4.0), my(4.5), sw, color);

                self.line(mx(4.5), my(4.0), mx(14.5), my(4.0), sw, color);

                self.line(mx(15.0), my(4.5), mx(15.0), my(5.5), sw, color);
            },
            Icon::Stop => {

                let r = Rect::new(
                    mx(6.0).round() as i32,
                    my(6.0).round() as i32,
                    (12.0 * u).round() as i32,
                    (12.0 * u).round() as i32,
                );

                self.rrect(r, 2.2 * u, None, Some((sw, color)));
            },
            Icon::FileText => {

                let r = Rect::new(
                    mx(5.0).round() as i32,
                    my(3.0).round() as i32,
                    (14.0 * u).round() as i32,
                    (18.0 * u).round() as i32,
                );

                self.rrect(r, 2.0 * u, None, Some((sw, color)));

                self.line(mx(8.5), my(9.0), mx(15.5), my(9.0), sw, color);

                self.line(mx(8.5), my(13.0), mx(15.5), my(13.0), sw, color);

                self.line(mx(8.5), my(17.0), mx(13.0), my(17.0), sw, color);
            },
            Icon::Edit => {

                self.line(mx(11.0), my(4.0), mx(5.0), my(4.0), sw, color);

                self.line(mx(4.0), my(5.0), mx(4.0), my(19.0), sw, color);

                self.line(mx(5.0), my(20.0), mx(19.0), my(20.0), sw, color);

                self.line(mx(20.0), my(19.0), mx(20.0), my(13.0), sw, color);

                self.line(mx(18.5), my(3.5), mx(10.0), my(12.0), sw, color);

                self.line(mx(20.5), my(5.5), mx(12.0), my(14.0), sw, color);

                self.line(mx(18.5), my(3.5), mx(20.5), my(5.5), sw, color);

                self.line(mx(10.0), my(12.0), mx(9.0), my(15.0), sw, color);

                self.line(mx(12.0), my(14.0), mx(9.0), my(15.0), sw, color);
            },
            Icon::Trash => {

                self.line(mx(4.0), my(6.5), mx(20.0), my(6.5), sw, color);

                self.line(mx(9.0), my(4.0), mx(15.0), my(4.0), sw, color);

                let body = Rect::new(
                    mx(6.5).round() as i32,
                    my(6.5).round() as i32,
                    (11.0 * u).round() as i32,
                    (13.5 * u).round() as i32,
                );

                self.rrect(body, 2.0 * u, None, Some((sw, color)));

                self.line(mx(10.0), my(10.5), mx(10.0), my(16.0), sw * 0.9, color);

                self.line(mx(14.0), my(10.5), mx(14.0), my(16.0), sw * 0.9, color);
            },
            Icon::Link => {

                self.arc((mx(8.0), my(12.0)), 4.2 * u, (PI * 0.5, PI * 1.5), sw, color);

                self.line(mx(8.0), my(7.8), mx(10.5), my(7.8), sw, color);

                self.line(mx(8.0), my(16.2), mx(10.5), my(16.2), sw, color);

                self.arc((mx(16.0), my(12.0)), 4.2 * u, (-PI * 0.5, PI * 0.5), sw, color);

                self.line(mx(13.5), my(7.8), mx(16.0), my(7.8), sw, color);

                self.line(mx(13.5), my(16.2), mx(16.0), my(16.2), sw, color);

                self.line(mx(9.0), my(12.0), mx(15.0), my(12.0), sw, color);
            },
            Icon::Unlink => {

                self.arc((mx(7.8), my(12.0)), 4.2 * u, (PI * 0.5, PI * 1.5), sw, color);

                self.line(mx(7.8), my(7.8), mx(10.0), my(7.8), sw, color);

                self.line(mx(7.8), my(16.2), mx(10.0), my(16.2), sw, color);

                self.arc((mx(16.2), my(12.0)), 4.2 * u, (-PI * 0.5, PI * 0.5), sw, color);

                self.line(mx(14.0), my(7.8), mx(16.2), my(7.8), sw, color);

                self.line(mx(14.0), my(16.2), mx(16.2), my(16.2), sw, color);

                self.line(mx(4.0), my(4.0), mx(20.0), my(20.0), sw, color);
            },
            Icon::Activity => {

                let pts = [
                    (2.5, 12.0),
                    (6.5, 12.0),
                    (9.5, 4.5),
                    (14.5, 19.5),
                    (17.5, 12.0),
                    (21.5, 12.0),
                ];

                for pair in pts.windows(2) {

                    self.line(mx(pair[0].0), my(pair[0].1), mx(pair[1].0), my(pair[1].1), sw, color);
                }
            },
            Icon::Server => {

                let top = Rect::new(
                    mx(3.0).round() as i32,
                    my(3.5).round() as i32,
                    (18.0 * u).round() as i32,
                    (7.0 * u).round() as i32,
                );

                let bot = Rect::new(
                    mx(3.0).round() as i32,
                    my(13.5).round() as i32,
                    (18.0 * u).round() as i32,
                    (7.0 * u).round() as i32,
                );

                self.rrect(top, 2.0 * u, None, Some((sw, color)));

                self.rrect(bot, 2.0 * u, None, Some((sw, color)));

                self.circle(mx(7.0), my(7.0), 1.2 * u, color);

                self.circle(mx(7.0), my(17.0), 1.2 * u, color);
            },
            Icon::Shield => {

                let pts = [
                    (12.0, 3.0),
                    (19.0, 6.0),
                    (19.0, 12.0),
                    (15.8, 17.5),
                    (12.0, 20.5),
                    (8.2, 17.5),
                    (5.0, 12.0),
                    (5.0, 6.0),
                    (12.0, 3.0),
                ];

                for pair in pts.windows(2) {

                    self.line(mx(pair[0].0), my(pair[0].1), mx(pair[1].0), my(pair[1].1), sw, color);
                }
            },
        }
    }

    pub fn measure_text(&self, text: &str, font: FontRole) -> (i32, i32) {

        if text.is_empty() {

            return (0, 0);
        }

        unsafe {

            let old = SelectObject(self.hdc, self.fonts.get(font));

            let mut w = wide(text);

            w.pop();

            let mut sz = windows_sys::Win32::Foundation::SIZE::default();

            GetTextExtentPoint32W(self.hdc, w.as_ptr(), w.len() as i32, &mut sz);

            SelectObject(self.hdc, old);

            (sz.cx, sz.cy)
        }
    }

    pub fn draw_text(&self, text: &str, rect: Rect, font: FontRole, color: Rgba, flags: u32) {

        if text.is_empty() || rect.w <= 0 || rect.h <= 0 {

            return;
        }

        unsafe {

            let old = SelectObject(self.hdc, self.fonts.get(font));

            SetTextColor(self.hdc, color.colorref());

            let mut w = wide(text);

            w.pop();

            let mut r = rect.to_win();

            DrawTextW(self.hdc, w.as_mut_ptr(), w.len() as i32, &mut r, flags | DT_NOPREFIX);

            SelectObject(self.hdc, old);
        }
    }

    pub fn button_width(&self, icon: Option<Icon>, label: &str) -> i32 {

        if label.is_empty() {

            return self.px(28.0);
        }

        let (tw, _) = self.measure_text(label, FontRole::SansMedium);

        let icon_extra = if icon.is_some() { self.px(19.0) } else { 0 };

        tw + icon_extra + self.px(20.0)
    }

    pub fn draw_button(&mut self, rect: Rect, role: ButtonRole, state: WidgetState, icon: Option<Icon>, label: &str) {

        let (bg, border, fg) = match role {
            ButtonRole::Primary => {

                let b = match state {
                    WidgetState::Normal => theme::PRIMARY_BG,
                    WidgetState::Hover => theme::PRIMARY_HOVER,
                    WidgetState::Pressed => theme::PRIMARY_PRESS,
                };

                (b, theme::PRIMARY_BORDER, theme::WHITE)
            },
            ButtonRole::Secondary => {

                let b = match state {
                    WidgetState::Normal => theme::SECONDARY_BG,
                    WidgetState::Hover => theme::SECONDARY_HOVER,
                    WidgetState::Pressed => theme::SECONDARY_PRESS,
                };

                (b, theme::SECONDARY_BORDER, theme::SECONDARY_TEXT)
            },
            ButtonRole::Warning => {

                let b = match state {
                    WidgetState::Normal => theme::WARNING_BG,
                    WidgetState::Hover => theme::WARNING_HOVER,
                    WidgetState::Pressed => theme::WARNING_PRESS,
                };

                (b, theme::WARNING_BORDER, theme::WARNING_TEXT)
            },
        };

        let radius = 6.0 * self.scale as f32;

        self.rrect(rect, radius, Some(bg), Some((1.0, border)));

        let icon_sz = 13.5 * self.scale as f32;

        let cy = rect.y as f32 + rect.h as f32 * 0.5;

        if label.is_empty() {

            if let Some(ic) = icon {

                self.draw_icon(ic, rect.x as f32 + rect.w as f32 * 0.5, cy, icon_sz, fg);
            }

            return;
        }

        if let Some(ic) = icon {

            let (tw, _) = self.measure_text(label, FontRole::SansMedium);

            let gap = self.px(5.5);

            let total = icon_sz.round() as i32 + gap + tw;

            let start_x = rect.x + (rect.w - total) / 2;

            self.draw_icon(ic, start_x as f32 + icon_sz * 0.5, cy, icon_sz, fg);

            let text_rect = Rect::new(start_x + icon_sz.round() as i32 + gap, rect.y, tw + 4, rect.h);

            self.draw_text(
                label,
                text_rect,
                FontRole::SansMedium,
                fg,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE,
            );
        } else {

            self.draw_text(
                label,
                rect,
                FontRole::SansMedium,
                fg,
                DT_CENTER | DT_VCENTER | DT_SINGLELINE,
            );
        }
    }

    pub fn present(&self, target_hdc: HDC) {

        unsafe {

            BitBlt(target_hdc, 0, 0, self.width, self.height, self.hdc, 0, 0, SRCCOPY);
        }
    }
}
