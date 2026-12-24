//! 无头设计系统截图工具（仅测试期编译，`src/gui/screenshot.rs`）。
//!
//! 用途：在不拉起真实 GUI 窗口（避免占用 `Local\KovaaksRoute3TelemetryMutex` 单实例互斥锁、
//! 避免在隔离沙盒桌面创建不可见窗口）的前提下，把**真实的 `widgets.rs` / `app.rs` 组件代码**
//! 渲染成 PNG，用于验收 Apple 石墨 UI 改版后的视觉结果。
//!
//! 实现要点：
//! - `egui::Context::run` 产出 `FullOutput` → `Context::tessellate` 得到三角形网格；
//! - 自带一个极简软件光栅器（三角形重心插值 + 字体图集双线性采样 + 预乘 alpha 混合）；
//! - 自带一个无第三方依赖的 PNG 编码器（zlib stored block + CRC32 + Adler32）。
//!
//! 全部代码不引入任何新依赖，不进入 Release 二进制。

#![cfg(test)]
#![allow(float_literal_f32_fallback)]

use std::fs;
use std::path::{Path, PathBuf};

use eframe::egui::{self, epaint, Color32, Pos2, Rect, TextureId, Vec2};

// ============================================================================
// PNG 编码（无依赖）
// ============================================================================

fn crc32(data: &[u8]) -> u32 {
    static TABLE: std::sync::OnceLock<Vec<u32>> = std::sync::OnceLock::new();
    let table = TABLE.get_or_init(|| {
        let mut t = Vec::with_capacity(256);
        for n in 0..256u32 {
            let mut c = n;
            for _ in 0..8 {
                c = if c & 1 != 0 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
            }
            t.push(c);
        }
        t
    });
    let mut c = 0xFFFF_FFFFu32;
    for b in data {
        c = table[((c ^ *b as u32) & 0xFF) as usize] ^ (c >> 8);
    }
    c ^ 0xFFFF_FFFF
}

fn adler32(data: &[u8]) -> u32 {
    let (mut a, mut b) = (1u32, 0u32);
    for byte in data {
        a = (a + *byte as u32) % 65521;
        b = (b + a) % 65521;
    }
    (b << 16) | a
}

fn push_chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    let mut body = Vec::with_capacity(4 + data.len());
    body.extend_from_slice(kind);
    body.extend_from_slice(data);
    out.extend_from_slice(&body);
    out.extend_from_slice(&crc32(&body).to_be_bytes());
}

/// 把 RGBA8 像素编码为 PNG。
///
/// zlib 使用**定长 Huffman + 仅 distance=1 的游程匹配**（无第三方依赖）：
/// 扁平 UI 的扫描线存在大量连续相同字节，压缩比可达 10:1 以上。
fn encode_png(width: usize, height: usize, rgba: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&[137, 80, 78, 71, 13, 10, 26, 10]);

    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&(width as u32).to_be_bytes());
    ihdr.extend_from_slice(&(height as u32).to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
    push_chunk(&mut out, b"IHDR", &ihdr);

    // 原始扫描线：首行 filter 0，其余行使用 filter 2（Up）。
    // 扁平 UI 的相邻行高度相似，Up 滤波后会产生大段连续 0，
    // 正好让下面的 distance=1 游程编码发挥最大压缩比。
    let stride = width * 4;
    let mut raw = Vec::with_capacity((stride + 1) * height);
    for y in 0..height {
        let row = &rgba[y * stride..(y + 1) * stride];
        if y == 0 {
            raw.push(0);
            raw.extend_from_slice(row);
        } else {
            let prev = &rgba[(y - 1) * stride..y * stride];
            raw.push(2);
            for i in 0..stride {
                raw.push(row[i].wrapping_sub(prev[i]));
            }
        }
    }

    let mut z = vec![0x78, 0x01];
    z.extend_from_slice(&deflate_fixed(&raw));
    z.extend_from_slice(&adler32(&raw).to_be_bytes());
    push_chunk(&mut out, b"IDAT", &z);
    push_chunk(&mut out, b"IEND", &[]);
    out
}

// ---------------------------------------------------------------------------
// 定长 Huffman deflate（仅字面量 + distance=1 游程）
// ---------------------------------------------------------------------------

struct BitWriter {
    buf: Vec<u8>,
    acc: u32,
    nbits: u32,
}

impl BitWriter {
    fn new() -> Self {
        Self {
            buf: Vec::new(),
            acc: 0,
            nbits: 0,
        }
    }

    /// LSB-first 写入 `n` 位（`value` 的低位在前）。
    fn put(&mut self, value: u32, n: u32) {
        self.acc |= (value & ((1u32 << n) - 1)) << self.nbits;
        self.nbits += n;
        while self.nbits >= 8 {
            self.buf.push((self.acc & 0xFF) as u8);
            self.acc >>= 8;
            self.nbits -= 8;
        }
    }

    /// 写入一个定长 Huffman 码（码字需按 MSB-first 写入，故先做位反转）。
    fn put_code(&mut self, code: u32, len: u32) {
        let mut rev = 0u32;
        for i in 0..len {
            if code & (1 << (len - 1 - i)) != 0 {
                rev |= 1 << i;
            }
        }
        self.put(rev, len);
    }

    fn finish(mut self) -> Vec<u8> {
        if self.nbits > 0 {
            self.buf.push((self.acc & 0xFF) as u8);
        }
        self.buf
    }
}

/// 写出一个字面量字节（定长 Huffman 码表）。
fn put_literal(w: &mut BitWriter, lit: u8) {
    if lit < 144 {
        w.put_code(0x30 + lit as u32, 8);
    } else {
        w.put_code(0x190 + (lit as u32 - 144), 9);
    }
}

/// 写出一个「长度 + distance=1」匹配（定长 Huffman 码表）。
fn put_run(w: &mut BitWriter, len: usize) {
    // (base, extra_bits, symbol)
    const TABLE: [(usize, u32, u32); 29] = [
        (3, 0, 257),
        (4, 0, 258),
        (5, 0, 259),
        (6, 0, 260),
        (7, 0, 261),
        (8, 0, 262),
        (9, 0, 263),
        (10, 0, 264),
        (11, 1, 265),
        (13, 1, 266),
        (15, 1, 267),
        (17, 1, 268),
        (19, 2, 269),
        (23, 2, 270),
        (27, 2, 271),
        (31, 2, 272),
        (35, 3, 273),
        (43, 3, 274),
        (51, 3, 275),
        (59, 3, 276),
        (67, 4, 277),
        (83, 4, 278),
        (99, 4, 279),
        (115, 4, 280),
        (131, 5, 281),
        (163, 5, 282),
        (195, 5, 283),
        (227, 5, 284),
        (258, 0, 285),
    ];
    let mut idx = TABLE.len() - 1;
    for (i, (base, _, _)) in TABLE.iter().enumerate() {
        if len < *base {
            idx = i - 1;
            break;
        }
    }
    let (base, extra, sym) = TABLE[idx];
    if sym <= 279 {
        w.put_code(sym - 256, 7);
    } else {
        w.put_code(0xC0 + (sym - 280), 8);
    }
    if extra > 0 {
        w.put((len - base) as u32, extra);
    }
    // distance = 1 → 定长 5 位距离码 0
    w.put_code(0, 5);
}

fn deflate_fixed(data: &[u8]) -> Vec<u8> {
    let mut w = BitWriter::new();
    w.put(1, 1); // BFINAL = 1
    w.put(1, 2); // BTYPE = 01（定长 Huffman）

    let mut i = 0usize;
    while i < data.len() {
        // 统计从 i 开始、长度上限 258 的相同字节游程
        let b = data[i];
        let mut run = 1usize;
        while i + run < data.len() && data[i + run] == b && run < 258 {
            run += 1;
        }
        if run >= 4 {
            put_literal(&mut w, b);
            put_run(&mut w, run - 1);
            i += run;
        } else {
            put_literal(&mut w, b);
            i += 1;
        }
    }
    w.put_code(0, 7); // end-of-block（symbol 256）
    w.finish()
}

// ============================================================================
// 极简软件光栅器
// ============================================================================

struct Canvas {
    w: usize,
    h: usize,
    /// 预乘 alpha 的浮点 RGBA
    px: Vec<[f32; 4]>,
}

impl Canvas {
    fn new(w: usize, h: usize, bg: Color32) -> Self {
        let c = bg.to_array();
        Self {
            w,
            h,
            px: vec![
                [
                    c[0] as f32 / 255.0,
                    c[1] as f32 / 255.0,
                    c[2] as f32 / 255.0,
                    c[3] as f32 / 255.0,
                ];
                w * h
            ],
        }
    }

    #[inline]
    fn blend(&mut self, x: usize, y: usize, src: [f32; 4]) {
        let d = &mut self.px[y * self.w + x];
        let inv = 1.0 - src[3];
        d[0] = src[0] + d[0] * inv;
        d[1] = src[1] + d[1] * inv;
        d[2] = src[2] + d[2] * inv;
        d[3] = src[3] + d[3] * inv;
    }

    fn to_rgba8(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.w * self.h * 4);
        for p in &self.px {
            let a = p[3].clamp(0.0, 1.0);
            let un = |v: f32| {
                if a <= 0.0 {
                    0u8
                } else {
                    (v / a * 255.0).round().clamp(0.0, 255.0) as u8
                }
            };
            out.push(un(p[0]));
            out.push(un(p[1]));
            out.push(un(p[2]));
            out.push((a * 255.0).round().clamp(0.0, 255.0) as u8);
        }
        out
    }
}

#[inline]
fn edge(a: Pos2, b: Pos2, p: (f32, f32)) -> f32 {
    (p.0 - a.x) * (b.y - a.y) - (p.1 - a.y) * (b.x - a.x)
}

/// 字体图集双线性采样（覆盖率）。
fn sample_font(font: &epaint::FontImage, u: f32, v: f32) -> f32 {
    let (fw, fh) = (font.size[0] as f32, font.size[1] as f32);
    if fw <= 0.0 || fh <= 0.0 {
        return 1.0;
    }
    let fx = (u * fw - 0.5).clamp(0.0, fw - 1.0);
    let fy = (v * fh - 0.5).clamp(0.0, fh - 1.0);
    let x0 = fx.floor() as usize;
    let y0 = fy.floor() as usize;
    let x1 = (x0 + 1).min(font.size[0] - 1);
    let y1 = (y0 + 1).min(font.size[1] - 1);
    let tx = fx - x0 as f32;
    let ty = fy - y0 as f32;
    let at = |x: usize, y: usize| font.pixels[y * font.size[0] + x];
    let a = at(x0, y0) * (1.0 - tx) + at(x1, y0) * tx;
    let b = at(x0, y1) * (1.0 - tx) + at(x1, y1) * tx;
    (a * (1.0 - ty) + b * ty).clamp(0.0, 1.0)
}

// Capture the colour textures the native renderer receives. Unlike the font
// atlas, heatmaps upload only when their data changes, not on every frame.
type QaTextureMap = std::collections::HashMap<TextureId, std::sync::Arc<egui::ColorImage>>;
pub(crate) fn observe_color_textures(ctx: &egui::Context, changes: &egui::TexturesDelta) {
    if changes.free.is_empty()
        && !changes
            .set
            .iter()
            .any(|(_, d)| matches!(d.image, egui::ImageData::Color(_)))
    {
        return;
    }
    ctx.data_mut(|d| {
        let textures =
            d.get_temp_mut_or_default::<QaTextureMap>(egui::Id::new("qa-color-textures"));
        for id in &changes.free {
            textures.remove(id);
        }
        for (id, delta) in &changes.set {
            let egui::ImageData::Color(image) = &delta.image else {
                continue;
            };
            if let Some([x, y]) = delta.pos {
                if let Some(old) = textures.get_mut(id) {
                    let dst = std::sync::Arc::make_mut(old);
                    for row in 0..image.height() {
                        let start = (y + row) * dst.width() + x;
                        dst.pixels[start..start + image.width()].copy_from_slice(
                            &image.pixels[row * image.width()..(row + 1) * image.width()],
                        );
                    }
                }
            } else {
                textures.insert(*id, image.clone());
            }
        }
    });
}

fn sample_color(tex: &egui::ColorImage, u: f32, v: f32) -> [f32; 4] {
    let x = (u * tex.width() as f32 - 0.5).clamp(0., (tex.width() - 1) as f32);
    let y = (v * tex.height() as f32 - 0.5).clamp(0., (tex.height() - 1) as f32);
    let (a, b) = (x as usize, y as usize);
    let (c, d) = ((a + 1).min(tex.width() - 1), (b + 1).min(tex.height() - 1));
    let pix = |x, y| tex[(x, y)].to_array();
    let (p, q, r, s) = (pix(a, b), pix(c, b), pix(a, d), pix(c, d));
    let (i, j) = (x.fract(), y.fract());
    std::array::from_fn(|k| {
        (((1. - i) * p[k] as f32 + i * q[k] as f32) * (1. - j)
            + ((1. - i) * r[k] as f32 + i * s[k] as f32) * j)
            / 255.
    })
}

#[test]
fn screenshot_samples_a_color_texture_between_its_actual_pixels() {
    let tex = egui::ColorImage {
        size: [2, 1],
        pixels: vec![Color32::RED, Color32::BLUE],
    };
    assert_eq!(sample_color(&tex, 0.25, 0.5), [1., 0., 0., 1.]);
    assert_eq!(sample_color(&tex, 0.50, 0.5), [0.5, 0., 0.5, 1.]);
    assert_eq!(sample_color(&tex, 0.75, 0.5), [0., 0., 1., 1.]);
}

/// 把 `egui::Context` 的一帧输出光栅化并写成 PNG。
pub(crate) fn render_to_png(
    ctx: &egui::Context,
    full: egui::FullOutput,
    screen: Vec2,
    ppp: f32,
    bg: Color32,
    out_path: &Path,
) -> std::io::Result<()> {
    let primitives = ctx.tessellate(full.shapes, ppp);
    observe_color_textures(ctx, &full.textures_delta);
    let textures = ctx.data(|d| d.get_temp::<QaTextureMap>(egui::Id::new("qa-color-textures"))).unwrap_or_default();
    let font = ctx.fonts(|f| f.image());
    let w = (screen.x * ppp).round().max(1.0) as usize;
    let h = (screen.y * ppp).round().max(1.0) as usize;
    let mut canvas = Canvas::new(w, h, bg);

    for prim in &primitives {
        let epaint::Primitive::Mesh(mesh) = &prim.primitive else {
            continue;
        };
        let is_font = mesh.texture_id == TextureId::Managed(0);
        let clip = Rect::from_min_max(
            Pos2::new(prim.clip_rect.min.x * ppp, prim.clip_rect.min.y * ppp),
            Pos2::new(prim.clip_rect.max.x * ppp, prim.clip_rect.max.y * ppp),
        );
        for tri in mesh.indices.as_chunks::<3>().0 {
            let v0 = &mesh.vertices[tri[0] as usize];
            let v1 = &mesh.vertices[tri[1] as usize];
            let v2 = &mesh.vertices[tri[2] as usize];
            let p0 = Pos2::new(v0.pos.x * ppp, v0.pos.y * ppp);
            let p1 = Pos2::new(v1.pos.x * ppp, v1.pos.y * ppp);
            let p2 = Pos2::new(v2.pos.x * ppp, v2.pos.y * ppp);
            let area = edge(p0, p1, (p2.x, p2.y));
            if area.abs() < 1e-6 {
                continue;
            }
            let lim_x = (w as f32 - 1.0).max(0.0);
            let lim_y = (h as f32 - 1.0).max(0.0);
            let min_x = p0.x.min(p1.x).min(p2.x).floor().max(clip.min.x).max(0.0) as usize;
            let max_x = p0
                .x
                .max(p1.x)
                .max(p2.x)
                .ceil()
                .min(clip.max.x)
                .min(lim_x)
                .max(0.0) as usize;
            let min_y = p0.y.min(p1.y).min(p2.y).floor().max(clip.min.y).max(0.0) as usize;
            let max_y = p0
                .y
                .max(p1.y)
                .max(p2.y)
                .ceil()
                .min(clip.max.y)
                .min(lim_y)
                .max(0.0) as usize;
            if min_x > max_x || min_y > max_y {
                continue;
            }
            for y in min_y..=max_y {
                for x in min_x..=max_x {
                    let pt = (x as f32 + 0.5, y as f32 + 0.5);
                    let w0 = edge(p1, p2, pt) / area;
                    let w1 = edge(p2, p0, pt) / area;
                    let w2 = 1.0 - w0 - w1;
                    if w0 < -0.0005 || w1 < -0.0005 || w2 < -0.0005 {
                        continue;
                    }
                    let u = v0.uv.x * w0 + v1.uv.x * w1 + v2.uv.x * w2;
                    let v = v0.uv.y * w0 + v1.uv.y * w1 + v2.uv.y * w2;
                    let cov = if is_font { sample_font(&font, u, v) } else { 1.0 };
                    if cov <= 0.0 {
                        continue;
                    }
                    let tint = textures.get(&mesh.texture_id).map_or([1.;4], |tex| sample_color(tex,u,v));
                    let c0 = v0.color.to_array();
                    let c1 = v1.color.to_array();
                    let c2 = v2.color.to_array();
                    let mut src = [0.0f32; 4];
                    for ch in 0..4 {
                        let c = c0[ch] as f32 * w0 + c1[ch] as f32 * w1 + c2[ch] as f32 * w2;
                        src[ch] = c / 255.0 * cov * tint[ch];
                    }
                    canvas.blend(x, y, src);
                }
            }
        }
    }

    if let Some(parent) = out_path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(out_path, encode_png(w, h, &canvas.to_rgba8()))
}

/// 在给定的 `egui::Context` 上无头渲染一帧并输出 PNG。
///
/// `add_contents` 负责完整的面板布局（`SidePanel` / `CentralPanel` 等）。
pub(crate) fn capture(
    ctx: &egui::Context,
    size: Vec2,
    bg: Color32,
    out_path: &Path,
    add_contents: impl FnOnce(&egui::Context),
) -> std::io::Result<()> {
    let input = egui::RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
        ..Default::default()
    };
    let full = ctx.run(input, add_contents);
    render_to_png(ctx, full, size, 1.0, bg, out_path)
}

/// 截图输出目录：`<仓库根>/docs/screenshots/`。
pub(crate) fn screenshot_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("docs/screenshots")
}
