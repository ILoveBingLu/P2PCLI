//! 隐私屏两个平台共用的部分：按样式画背景（纯黑、内置主题、自定义图片铺满），时钟的字，
//! 远程注入的键鼠打的标记（拦本机键鼠时认这个放行）。
//!
//! 内置主题是程序画出来的风景和抽象画（远山、沙丘、流光、极光……），最后一张是黑底加 P2PCLI 的标志：天空渐变、一层层带雾的山脊、
//! 丝带、光幕、星星、等高线，最后加暗角和一点颗粒（放大以后不出色带）。同样的主题每次画得一样。
//! 设置页里的小样也用这里画，看到的就是盖上以后的样子。
//!
//! 遮挡窗口、拦键鼠各平台自己做：
//! - Windows：每块屏幕一个置顶窗口，SetWindowDisplayAffinity 让抓屏看不到它；低级键鼠钩子拦本机输入
//! - macOS：每块屏幕一个最高层窗口，抓屏时把它排除掉；事件拦截（event tap）拦本机输入

use std::path::Path;

use anyhow::{Context, Result};
use image::RgbaImage;
use p2pcli_core::screen::{PRIVACY_PRESETS, PrivacyBackground, PrivacyStyle};

/// 远程注入的键鼠带的标记（Windows 是 SendInput 的 dwExtraInfo，macOS 是事件源的 userData）。
/// 隐私屏拦本机键鼠时，带这个标记的放行
pub(crate) const INPUT_TAG: u32 = 0x5032_4349;

type Rgb = [f32; 3];

fn rgb(c: [u8; 3]) -> Rgb {
    c.map(f32::from)
}

// ---------------------------------------------------------------- 噪声

/// 整数格点上的伪随机数（0~1），同样的输入每次一样
fn hash(x: i32, y: i32, seed: u32) -> f32 {
    let mut h = (x as u32).wrapping_mul(0x9E37_79B1) ^ (y as u32).wrapping_mul(0x85EB_CA77) ^ seed.wrapping_mul(0xC2B2_AE3D);
    h ^= h >> 15;
    h = h.wrapping_mul(0x2C1B_3C6D);
    h ^= h >> 12;
    h = h.wrapping_mul(0x297A_2D39);
    h ^= h >> 15;
    (h & 0xFF_FFFF) as f32 / 16_777_215.0
}

fn smooth(t: f32) -> f32 {
    t * t * (3.0 - 2.0 * t)
}

fn smoothstep(a: f32, b: f32, x: f32) -> f32 {
    smooth(((x - a) / (b - a)).clamp(0.0, 1.0))
}

fn mix(a: Rgb, b: Rgb, t: f32) -> Rgb {
    [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t, a[2] + (b[2] - a[2]) * t]
}

/// 一维平滑噪声（0~1）
fn noise1(x: f32, seed: u32) -> f32 {
    let i = x.floor();
    let t = smooth(x - i);
    let i = i as i32;
    hash(i, 0, seed) + (hash(i + 1, 0, seed) - hash(i, 0, seed)) * t
}

/// 一维分形噪声（0~1）：几层越来越细、越来越淡的噪声叠起来，像山脊、云的边
fn fbm1(x: f32, seed: u32, octaves: u32) -> f32 {
    let (mut sum, mut amp, mut freq, mut norm) = (0.0, 1.0, 1.0, 0.0);
    for k in 0..octaves {
        sum += amp * noise1(x * freq, seed.wrapping_add(k * 101));
        norm += amp;
        amp *= 0.5;
        freq *= 2.03;
    }
    sum / norm
}

/// 二维平滑噪声（0~1）
fn noise2(x: f32, y: f32, seed: u32) -> f32 {
    let (ix, iy) = (x.floor(), y.floor());
    let (tx, ty) = (smooth(x - ix), smooth(y - iy));
    let (ix, iy) = (ix as i32, iy as i32);
    let a = hash(ix, iy, seed) + (hash(ix + 1, iy, seed) - hash(ix, iy, seed)) * tx;
    let b = hash(ix, iy + 1, seed) + (hash(ix + 1, iy + 1, seed) - hash(ix, iy + 1, seed)) * tx;
    a + (b - a) * ty
}

fn fbm2(x: f32, y: f32, seed: u32, octaves: u32) -> f32 {
    let (mut sum, mut amp, mut freq, mut norm) = (0.0, 1.0, 1.0, 0.0);
    for k in 0..octaves {
        sum += amp * noise2(x * freq + k as f32 * 17.3, y * freq - k as f32 * 9.1, seed.wrapping_add(k * 131));
        norm += amp;
        amp *= 0.5;
        freq *= 2.01;
    }
    sum / norm
}

// ---------------------------------------------------------------- 画布

/// 浮点的画布（0~255），u、v 是横竖的位置（0~1），竖着以屏幕高为 1 量距离
struct Canvas {
    w: usize,
    h: usize,
    px: Vec<Rgb>,
}

impl Canvas {
    fn new(w: u32, h: u32) -> Self {
        let (w, h) = (w.max(2) as usize, h.max(2) as usize);
        Canvas { w, h, px: vec![[0.0; 3]; w * h] }
    }

    fn aspect(&self) -> f32 {
        self.w as f32 / self.h as f32
    }

    /// 一个像素在 v 方向上有多高（边缘抗锯齿用）
    fn pv(&self) -> f32 {
        1.0 / self.h as f32
    }

    /// 每个像素按 (u, v, 原来的颜色) 换成新颜色
    fn each(&mut self, mut f: impl FnMut(f32, f32, Rgb) -> Rgb) {
        let (w, h) = (self.w, self.h);
        for y in 0..h {
            let v = y as f32 / (h - 1) as f32;
            for x in 0..w {
                let u = x as f32 / (w - 1) as f32;
                let i = y * w + x;
                self.px[i] = f(u, v, self.px[i]);
            }
        }
    }

    /// 竖着的渐变：几个停靠点（位置、颜色），中间平滑过渡
    fn sky(&mut self, stops: &[(f32, Rgb)]) {
        self.each(|_, v, _| {
            let mut c = stops[0].1;
            for pair in stops.windows(2) {
                let ((a, ca), (b, cb)) = (pair[0], pair[1]);
                if v >= a {
                    c = mix(ca, cb, smooth(((v - a) / (b - a)).clamp(0.0, 1.0)));
                }
            }
            c
        });
    }

    /// 一团柔和的色光，往 color 上靠（像网格渐变）。r 以屏幕高为 1，stretch 是横向拉长多少倍
    fn glow(&mut self, x: f32, y: f32, r: f32, stretch: f32, color: Rgb, a: f32) {
        let aspect = self.aspect();
        self.each(|u, v, c| {
            let (dx, dy) = ((u - x) * aspect / stretch, v - y);
            let k = a * (-(dx * dx + dy * dy) / (r * r)).exp();
            mix(c, color, k)
        });
    }

    /// 发光：滤色叠上去，只会更亮
    fn light(&mut self, x: f32, y: f32, r: f32, color: Rgb, a: f32) {
        let aspect = self.aspect();
        self.each(|u, v, c| {
            let (dx, dy) = ((u - x) * aspect, v - y);
            let k = a * (-(dx * dx + dy * dy) / (r * r)).exp();
            screen(c, color, k)
        });
    }

    /// 实心的圆（太阳、月亮），边缘抗锯齿
    fn disc(&mut self, x: f32, y: f32, r: f32, color: Rgb) {
        let (aspect, pv) = (self.aspect(), self.pv());
        self.each(|u, v, c| {
            let d = (((u - x) * aspect).powi(2) + (v - y).powi(2)).sqrt();
            mix(c, color, ((r - d) / pv + 0.5).clamp(0.0, 1.0))
        });
    }

    /// 一层山、沙丘、海面：edge(u) 是上沿的位置，往下填 fill(往下多深, u) 的颜色。
    /// 上沿抗锯齿；rim 是上沿一道细细的亮边（像逆光），fog 是上沿往下的一层雾（颜色、浓度、厚度）
    fn layer(&mut self, edge: impl Fn(f32) -> f32, fill: impl Fn(f32, f32) -> Rgb, rim: Option<(Rgb, f32)>, fog: Option<(Rgb, f32, f32)>) {
        let pv = self.pv();
        let edges: Vec<f32> = (0..self.w).map(|x| edge(x as f32 / (self.w - 1) as f32)).collect();
        let w = self.w;
        let mut x = 0;
        self.each(|u, v, c| {
            let e = edges[x];
            x = (x + 1) % w;
            let d = v - e;
            let cover = (d / pv + 0.5).clamp(0.0, 1.0);
            if cover <= 0.0 {
                return c;
            }
            let mut col = fill(d.max(0.0), u);
            if let Some((fc, a, depth)) = fog {
                col = mix(col, fc, a * (-d.max(0.0) / depth).exp());
            }
            if let Some((rc, a)) = rim {
                col = screen(col, rc, a * (-d.max(0.0) / (pv * 2.5)).exp());
            }
            mix(c, col, cover)
        });
    }

    /// 撒星星：每百万像素 density 颗，只撒在 v < below 的地方，越往下越少
    fn stars(&mut self, density: u32, below: f32, seed: u64) {
        let mut rng = Rng(0x9E37_79B9_7F4A_7C15 ^ seed);
        let (w, h) = (self.w as i32, self.h as i32);
        let count = (density as u64 * w as u64 * h as u64 / 1_000_000) as u32;
        // 画布小（小样）的时候星星也不能太大
        let size = (h as f32 / 1080.0).clamp(0.4, 2.0);
        for _ in 0..count {
            let (x, y) = ((rng.unit() * (w - 1) as f32) as i32, (rng.unit().powf(1.4) * below * (h - 1) as f32) as i32);
            let bright = (70.0 + rng.unit().powi(3) * 185.0) * size.clamp(0.8, 1.0);
            let big = rng.unit() > 0.96;
            let tint = if rng.unit() > 0.7 { [0.8, 0.88, 1.0] } else if rng.unit() > 0.85 { [1.0, 0.92, 0.8] } else { [1.0, 1.0, 1.0] };
            let mut add = |px: i32, py: i32, k: f32| {
                if px >= 0 && py >= 0 && px < w && py < h {
                    let p = &mut self.px[py as usize * w as usize + px as usize];
                    for (ch, t) in p.iter_mut().zip(tint) {
                        *ch = (*ch + bright * k * t).min(255.0);
                    }
                }
            };
            add(x, y, 1.0);
            if big && size >= 0.8 {
                for (dx, dy) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
                    add(x + dx, y + dy, 0.35);
                }
            }
        }
    }

    /// P2PCLI 的标志（app/src/assets/logo.svg 的图形：提示符、下划线、指针和四道点击的光），
    /// 中心在 (u, v)，高 size（以屏幕高为 1）。按距离场画，多大都清楚
    fn logo(&mut self, u: f32, v: f32, size: f32) {
        const GREEN: Rgb = [52.0, 211.0, 153.0];
        const GRAY: Rgb = [229.0, 231.0, 235.0];
        const BLUE: Rgb = [96.0, 165.0, 250.0];
        // 指针的轮廓（svg 里的圆角用弦代替，描 30 的圆边以后看不出来）
        const POINTER: [(f32, f32); 8] = [
            (578.89, 424.56),
            (594.56, 408.89),
            (858.56, 516.89),
            (856.78, 539.66),
            (752.41, 564.65),
            (734.65, 582.38),
            (709.69, 686.78),
            (686.89, 688.56),
        ];
        let (w, h) = (self.w as f32, self.h as f32);
        let px = size * h / 760.0; // 标志里一个单位多少像素
        let (cx, cy) = (u * (w - 1.0), v * (h - 1.0));
        let half = 380.0 * px + 2.0;
        let (x0, x1) = (((cx - half).floor().max(0.0)) as usize, ((cx + half).ceil().min(w - 1.0)) as usize);
        let (y0, y1) = (((cy - half).floor().max(0.0)) as usize, ((cy + half).ceil().min(h - 1.0)) as usize);
        let aa = |d: f32| (0.5 - d * px).clamp(0.0, 1.0);
        for y in y0..=y1 {
            for x in x0..=x1 {
                // 换成 svg 里的坐标（图形中心是 521, 483）
                let (lx, ly) = (521.0 + (x as f32 - cx) / px, 483.0 + (y as f32 - cy) / px);
                let p = (lx, ly);
                let mut c = self.px[y * self.w + x];
                let green = sd_segment(p, (196.0, 420.0), (356.0, 565.0)).min(sd_segment(p, (356.0, 565.0), (196.0, 710.0))) - 42.0;
                c = mix(c, GREEN, aa(green));
                let pointer = sd_polygon(p, &POINTER);
                // 下划线在指针周围挖掉一圈
                let bar = sd_segment(p, (466.0, 710.0), (698.0, 710.0)) - 42.0;
                c = mix(c, GRAY, aa(bar.max(-(pointer - 66.0))));
                c = mix(c, BLUE, aa(pointer - 30.0));
                let rays = [((698.0, 290.4), (650.0, 336.0)), ((484.4, 384.0), (414.8, 364.8)), ((506.0, 480.0), (460.4, 528.0)), ((534.8, 244.8), (554.0, 314.4))]
                    .iter()
                    .map(|&(a, b)| sd_segment(p, a, b))
                    .fold(f32::MAX, f32::min)
                    - 30.0;
                c = mix(c, BLUE, aa(rays));
                self.px[y * self.w + x] = c;
            }
        }
    }

    /// 收尾：四周压暗一点，有字时中间再压一圈暗晕，加一点颗粒（放大以后不出色带），转成 8 位
    fn finish(self, vignette: f32, text: bool, seed: u64) -> RgbaImage {
        let aspect = self.aspect();
        let (w, h) = (self.w as u32, self.h as u32);
        let mut rng = Rng(0x2545_F491_4F6C_DD1D ^ seed);
        RgbaImage::from_fn(w, h, |x, y| {
            let (u, v) = (x as f32 / (w - 1) as f32, y as f32 / (h - 1) as f32);
            let c = self.px[(y * w + x) as usize];
            let (cx, cy) = (u * 2.0 - 1.0, v * 2.0 - 1.0);
            let mut shade = 1.0 - vignette * (cx * cx * 0.5 + cy * cy).min(1.6);
            if text {
                let (tx, ty) = ((u - 0.5) * aspect / 1.5, (v - 0.48) / 0.45);
                shade *= 1.0 - 0.28 * (-(tx * tx + ty * ty) * 2.0).exp();
            }
            let n = (rng.unit() - 0.5) * 5.0;
            let px = [0, 1, 2].map(|i| (c[i] * shade + n).clamp(0.0, 255.0) as u8);
            image::Rgba([px[0], px[1], px[2], 255])
        })
    }
}

/// 点到线段的距离
fn sd_segment(p: (f32, f32), a: (f32, f32), b: (f32, f32)) -> f32 {
    let (pa, ba) = ((p.0 - a.0, p.1 - a.1), (b.0 - a.0, b.1 - a.1));
    let t = ((pa.0 * ba.0 + pa.1 * ba.1) / (ba.0 * ba.0 + ba.1 * ba.1)).clamp(0.0, 1.0);
    ((pa.0 - ba.0 * t).powi(2) + (pa.1 - ba.1 * t).powi(2)).sqrt()
}

/// 点到多边形的有向距离：里面是负的
fn sd_polygon(p: (f32, f32), pts: &[(f32, f32)]) -> f32 {
    let mut d = f32::MAX;
    let mut inside = false;
    for i in 0..pts.len() {
        let (a, b) = (pts[i], pts[(i + 1) % pts.len()]);
        d = d.min(sd_segment(p, a, b));
        if (a.1 > p.1) != (b.1 > p.1) && p.0 < a.0 + (p.1 - a.1) / (b.1 - a.1) * (b.0 - a.0) {
            inside = !inside;
        }
    }
    if inside { -d } else { d }
}

/// 滤色：像光一样叠上去
fn screen(c: Rgb, light: Rgb, k: f32) -> Rgb {
    [0, 1, 2].map(|i| 255.0 - (255.0 - c[i]) * (1.0 - k.clamp(0.0, 1.0) * light[i] / 255.0))
}

/// 简单的伪随机数，同一个种子每次画出来一样（星星不会每次换位置）
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 16) as u32
    }
    fn unit(&mut self) -> f32 {
        (self.next() & 0xFFFF) as f32 / 65535.0
    }
}

// ---------------------------------------------------------------- 主题

/// 山脊线：平滑的起伏加上尖一点的峰（ridged 噪声），base 是平均高度，amp 是起伏
fn ridge(u: f32, base: f32, amp: f32, freq: f32, seed: u32) -> f32 {
    let smooth_part = fbm1(u * freq, seed, 5);
    let n = fbm1(u * freq * 1.7 + 3.1, seed ^ 0x55, 4);
    let peaks = 1.0 - (2.0 * n - 1.0).abs();
    base - amp * (0.55 * smooth_part + 0.45 * peaks * peaks)
}

/// 一层层的山：从远到近，颜色从 far 到 near。每层山顶颜色实、往下越来越化进雾里（fog），
/// 前一层压在后一层的雾上，层次就出来了。trees 不是 0 时山脊上加一排参差的树梢
fn mountains(c: &mut Canvas, layers: &[(f32, f32, f32)], far: Rgb, near: Rgb, fog: Rgb, trees: f32, seed: u32) {
    let n = layers.len().max(2) as f32 - 1.0;
    for (i, &(base, amp, freq)) in layers.iter().enumerate() {
        let t = i as f32 / n;
        let col = mix(far, near, t);
        let s = seed + i as u32 * 7;
        // 越近的树越大
        let tree = trees * (0.4 + 0.6 * t);
        c.layer(
            move |u| {
                let r = ridge(u, base, amp, freq, s);
                if tree > 0.0 {
                    let n = noise1(u * (260.0 - 120.0 * t), s ^ 0x77);
                    r - tree * (1.0 - (2.0 * n - 1.0).abs()).powi(3)
                } else {
                    r
                }
            },
            move |d, _| mix(col, fog, 0.55 * (1.0 - t * 0.6) * smoothstep(0.0, 0.16, d)),
            None,
            None,
        );
    }
}

/// 按 w×h 画第 index 个内置主题。text 为真时在中间压一圈柔和的暗晕，白字更清楚
fn render_theme(index: u8, w: u32, h: u32, text: bool) -> RgbaImage {
    let index = index.min(PRIVACY_PRESETS - 1);
    let mut c = Canvas::new(w, h);
    let mut vignette = 0.22;
    match index {
        // 远山：蓝调时刻，月亮，一层层带雾的山
        0 => {
            c.sky(&[(0.0, rgb([12, 16, 44])), (0.4, rgb([40, 50, 104])), (0.62, rgb([96, 98, 152])), (0.75, rgb([172, 146, 172]))]);
            c.light(0.74, 0.22, 0.18, rgb([150, 150, 210]), 0.35);
            c.disc(0.74, 0.22, 0.03, rgb([238, 236, 228]));
            c.light(0.74, 0.22, 0.05, rgb([255, 255, 245]), 0.25);
            mountains(
                &mut c,
                &[(0.6, 0.16, 1.5), (0.68, 0.15, 2.1), (0.76, 0.13, 2.8), (0.85, 0.11, 3.5), (0.95, 0.09, 4.2)],
                rgb([112, 108, 160]),
                rgb([10, 12, 30]),
                rgb([168, 146, 176]),
                0.0,
                11,
            );
        }
        // 沙丘：黄昏，落到沙丘后面的太阳，平滑的沙丘，迎光的一面亮
        1 => {
            c.sky(&[(0.0, rgb([34, 26, 72])), (0.32, rgb([110, 58, 112])), (0.56, rgb([222, 116, 104])), (0.7, rgb([252, 188, 132]))]);
            c.light(0.56, 0.68, 0.35, rgb([255, 170, 120]), 0.5);
            c.disc(0.56, 0.66, 0.06, rgb([255, 228, 180]));
            let dunes: [(f32, f32, f32, f32, [u8; 3]); 4] =
                [(0.7, 0.05, 1.3, 0.4, [204, 112, 100]), (0.77, 0.06, 1.7, 2.1, [160, 76, 90]), (0.86, 0.06, 1.2, 4.0, [104, 46, 74]), (0.95, 0.05, 1.6, 5.3, [54, 24, 52])];
            for (base, amp, freq, phase, col) in dunes {
                let col = col.map(f32::from);
                let edge = move |u: f32| base - amp * ((u * freq * std::f32::consts::TAU + phase).sin() * 0.7 + (u * freq * 2.3 * std::f32::consts::TAU + phase * 1.7).sin() * 0.3);
                c.layer(
                    edge,
                    |d, u| {
                        // 坡朝着太阳（左边高右边低）的一面亮一点
                        let slope = (edge(u + 0.002) - edge(u - 0.002)) / 0.004;
                        let lit = (slope * 2.5).clamp(-1.0, 1.0);
                        let c = [col[0] * (1.0 + 0.16 * lit), col[1] * (1.0 + 0.12 * lit), col[2] * (1.0 + 0.06 * lit)];
                        mix(c, [col[0] * 0.7, col[1] * 0.65, col[2] * 0.75], (d / 0.2).min(1.0))
                    },
                    Some((rgb([255, 210, 170]), 0.25)),
                    None,
                );
            }
        }
        // 流光：暗底上几条丝带一样的光，带高光和阴影
        2 => {
            c.sky(&[(0.0, rgb([8, 8, 22])), (1.0, rgb([14, 10, 32]))]);
            c.glow(0.85, 0.85, 0.6, 1.6, rgb([40, 24, 90]), 0.6);
            c.glow(0.1, 0.1, 0.5, 1.6, rgb([16, 30, 70]), 0.5);
            #[allow(clippy::type_complexity)]
            let ribbons: [(f32, f32, f32, f32, [u8; 3], [u8; 3]); 4] = [
                (0.78, 0.16, 1.1, 0.4, [56, 40, 160], [140, 90, 255]),
                (0.86, 0.14, 0.9, 2.2, [20, 60, 170], [80, 170, 255]),
                (0.93, 0.12, 1.3, 4.1, [20, 110, 150], [90, 230, 230]),
                (0.72, 0.1, 0.7, 5.0, [120, 30, 120], [240, 110, 200]),
            ];
            let tau = std::f32::consts::TAU;
            for (i, (base, amp, freq, phase, dark, bright)) in ribbons.into_iter().enumerate() {
                let (dark, bright) = (dark.map(f32::from), bright.map(f32::from));
                // 从左下斜着往右上飘
                let center = move |u: f32| base - 0.32 * u - amp * (u * freq * tau + phase).sin();
                let thick = move |u: f32| 0.05 + 0.04 * (u * freq * 1.3 * tau + phase * 2.0).sin().abs() + 0.01 * i as f32;
                let pv = c.pv();
                c.each(|u, v, col| {
                    let (m, t) = (center(u), thick(u));
                    let s = (v - m) / t; // -1 上沿，1 下沿
                    // 下面落一点阴影
                    let shadow = if s > 1.0 { 0.35 * (-(s - 1.0) * 2.5).exp() } else { 0.0 };
                    let col = [col[0] * (1.0 - shadow), col[1] * (1.0 - shadow), col[2] * (1.0 - shadow)];
                    let cover = ((1.0 - s.abs()) * t / pv + 0.5).clamp(0.0, 1.0);
                    if cover <= 0.0 {
                        return col;
                    }
                    // 横截面：上面亮、下面暗，靠上有一道高光，像弯着的绸子
                    let shade = mix(bright, dark, smoothstep(-1.0, 1.0, s));
                    let spec = (-((s + 0.55) / 0.18).powi(2)).exp() * 0.5;
                    let ribbon = screen(shade, [255.0, 255.0, 255.0], spec);
                    // 两头淡出
                    let fade = smoothstep(0.0, 0.25, u) * smoothstep(1.0, 0.75, u).max(0.35);
                    mix(col, ribbon, cover * (0.55 + 0.4 * fade))
                });
            }
        }
        // 极光：夜空、星星，柔和的光幕往上淡出，底下一道山影
        3 => {
            c.sky(&[(0.0, rgb([2, 6, 18])), (0.6, rgb([6, 20, 38])), (0.85, rgb([12, 40, 56]))]);
            c.stars(260, 0.85, 3);
            for (base, amp, freq, phase, height, seed, a) in [(0.5, 0.07, 0.8, 0.3, 0.26, 1u32, 0.85f32), (0.38, 0.05, 1.3, 2.0, 0.2, 2, 0.5)] {
                c.each(|u, v, col| {
                    let bottom = base + amp * (u * freq * std::f32::consts::TAU + phase).sin() + 0.03 * (fbm1(u * 3.0, seed, 3) - 0.5);
                    let d = bottom - v;
                    // 光幕的高度沿着横向慢慢变，出来自然的竖纹
                    let tall = height * (0.55 + 0.45 * fbm1(u * 26.0, seed + 9, 3));
                    let k = if d >= 0.0 { (-d / tall).exp() } else { (-(d / 0.012).powi(2)).exp() };
                    let strength = a * (0.4 + 0.6 * fbm1(u * 2.2 + 5.0, seed + 3, 3)) * (u * std::f32::consts::PI).sin().powf(0.5);
                    let hue = mix([60.0, 240.0, 160.0], [60.0, 150.0, 220.0], smoothstep(0.0, 0.18, d));
                    let hue = mix(hue, [140.0, 90.0, 210.0], smoothstep(0.12, 0.3, d));
                    screen(col, hue, k * strength)
                });
            }
            c.layer(
                |u| ridge(u, 0.92, 0.07, 3.0, 41),
                |_, _| [4.0, 8.0, 16.0],
                Some(([80.0, 200.0, 170.0], 0.12)),
                None,
            );
        }
        // 星夜：满天星星，斜跨一道带暗尘的银河，地平线一点光，近处低矮的山影
        4 => {
            c.sky(&[(0.0, rgb([6, 10, 32])), (0.5, rgb([20, 30, 78])), (0.82, rgb([62, 62, 124])), (0.95, rgb([120, 90, 140]))]);
            let aspect = c.aspect();
            c.each(|u, v, col| {
                // 银河：一条斜线附近的光带，噪声让它一团团的，中间亮、偏暖，再压几道暗尘
                let d = (v - (0.9 - 0.8 * u)) / (1.0 + 0.8f32.powi(2)).sqrt();
                let band = (-(d / 0.13).powi(2)).exp();
                let core = (-(d / 0.045).powi(2)).exp();
                let cloud = fbm2(u * aspect * 4.0, v * 4.0, 7, 5);
                let dust = smoothstep(0.52, 0.72, fbm2(u * aspect * 7.0 + 3.0, v * 7.0, 8, 4)) * (-(d / 0.05).powi(2)).exp();
                let k = (band * 0.55 + core * 0.35) * (0.3 + 0.7 * cloud) * (1.0 - 0.75 * dust);
                screen(col, mix([170.0, 170.0, 235.0], [250.0, 225.0, 220.0], core), k)
            });
            c.stars(1100, 0.92, 4);
            c.glow(0.3, 1.0, 0.4, 3.0, rgb([150, 90, 150]), 0.35);
            c.layer(|u| ridge(u, 0.97, 0.07, 2.2, 51), |_, _| [6.0, 7.0, 18.0], Some(([120.0, 110.0, 170.0], 0.15)), None);
        }
        // 海面：黄昏的海，太阳在海平线上，海面上一道碎金
        5 => {
            let horizon = 0.62;
            c.sky(&[(0.0, rgb([28, 36, 86])), (0.35, rgb([86, 92, 156])), (0.55, rgb([232, 160, 150])), (horizon, rgb([255, 204, 160]))]);
            c.light(0.5, horizon, 0.3, rgb([255, 180, 130]), 0.55);
            c.disc(0.5, horizon - 0.01, 0.045, rgb([255, 236, 200]));
            let aspect = c.aspect();
            c.layer(
                |_| horizon,
                |d, u| {
                    let base = mix([72.0, 70.0, 110.0], [8.0, 14.0, 38.0], smoothstep(0.0, 0.38, d));
                    // 碎金：太阳底下一竖条，越往下越宽，由一道道横着的波光组成
                    let width = 0.02 + d * 0.45;
                    let col = (-((u - 0.5) * aspect / width).powi(2)).exp();
                    let wave = fbm2(u * aspect * 18.0, d * 220.0 / (0.3 + d * 4.0), 21, 3);
                    let glint = col * smoothstep(0.45, 0.8, wave) * (1.0 - smoothstep(0.0, 0.38, d) * 0.6);
                    // 远处的海也有一点反光的横纹
                    let ripple = smoothstep(0.6, 0.85, fbm2(u * aspect * 6.0, d * 140.0, 22, 3)) * 0.12 * (1.0 - smoothstep(0.0, 0.2, d));
                    screen(screen(base, [255.0, 196.0, 150.0], glint * 0.9), [255.0, 190.0, 170.0], ripple)
                },
                None,
                None,
            );
        }
        // 雾林：清晨的雾，一层层的山林，远处几乎化在雾里
        6 => {
            c.sky(&[(0.0, rgb([46, 66, 74])), (0.45, rgb([104, 124, 126])), (0.66, rgb([158, 170, 164]))]);
            c.light(0.28, 0.24, 0.3, rgb([240, 236, 214]), 0.3);
            mountains(
                &mut c,
                &[(0.6, 0.1, 1.8), (0.68, 0.1, 2.4), (0.77, 0.09, 3.0), (0.86, 0.08, 3.6), (0.96, 0.07, 4.4)],
                rgb([112, 132, 128]),
                rgb([10, 24, 22]),
                rgb([164, 176, 168]),
                0.025,
                61,
            );
            vignette = 0.26;
        }
        // 石墨：近黑，左上一束柔和的光，极淡的等高线
        7 => {
            c.sky(&[(0.0, rgb([30, 30, 34])), (1.0, rgb([12, 12, 14]))]);
            c.glow(0.15, -0.1, 0.9, 1.4, rgb([72, 74, 82]), 0.6);
            contours(&mut c, 70, 3.0, 14.0, [200.0, 205.0, 215.0], 0.05, 0.1);
            vignette = 0.3;
        }
        // 等高线：深青色，地形图一样的细线，每五条一条粗的
        8 => {
            c.sky(&[(0.0, rgb([8, 30, 40])), (1.0, rgb([4, 14, 22]))]);
            c.glow(0.8, 0.2, 0.7, 1.5, rgb([16, 64, 72]), 0.6);
            c.glow(0.1, 0.9, 0.6, 1.5, rgb([10, 46, 60]), 0.5);
            contours(&mut c, 80, 2.4, 22.0, [110.0, 220.0, 210.0], 0.2, 0.42);
        }
        // 柔光：几团鲜艳的色光融在一起，像手机的默认壁纸
        9 => {
            c.sky(&[(0.0, rgb([22, 16, 66])), (1.0, rgb([40, 14, 70]))]);
            c.glow(0.08, 0.05, 0.65, 1.5, rgb([70, 50, 210]), 0.85);
            c.glow(0.2, 0.95, 0.6, 1.6, rgb([30, 120, 240]), 0.75);
            c.glow(0.92, 0.92, 0.7, 1.5, rgb([255, 90, 100]), 0.85);
            c.glow(1.0, 0.35, 0.5, 1.4, rgb([255, 160, 80]), 0.7);
            c.glow(0.55, 0.45, 0.4, 2.0, rgb([190, 60, 170]), 0.45);
        }
        // 标志：近黑的底，下面放 P2PCLI 的标志，背后一点点光
        _ => {
            c.sky(&[(0.0, rgb([8, 9, 12])), (1.0, rgb([4, 4, 6]))]);
            c.glow(0.5, 0.84, 0.28, 1.6, rgb([22, 30, 40]), 0.8);
            c.logo(0.5, 0.84, 0.12);
            vignette = 0.15;
        }
    }
    c.finish(vignette, text, index as u64)
}

/// 等高线：二维噪声当地形，按 levels 层切开画细线，每五条一条粗的（a_major）
fn contours(c: &mut Canvas, seed: u32, scale: f32, levels: f32, color: Rgb, a: f32, a_major: f32) {
    let (aspect, pv) = (c.aspect(), c.pv());
    let height = |u: f32, v: f32| fbm2(u * aspect * scale, v * scale, seed, 4) * levels;
    c.each(|u, v, col| {
        let z = height(u, v);
        // 线宽按坡度换算成像素，陡的地方线不会变粗、缓的地方不会断
        let gx = height(u + pv, v) - z;
        let gy = height(u, v + pv) - z;
        let grad = (gx * gx + gy * gy).sqrt().max(1e-5);
        let dist = (z - z.round()).abs() / grad;
        let major = (z.round() as i32).rem_euclid(5) == 0;
        let width = if major { 1.2 } else { 0.7 } * (c_px_scale(pv));
        let k = (1.0 - (dist - width * 0.5).max(0.0)).clamp(0.0, 1.0);
        screen(col, color, k * if major { a_major } else { a })
    });
}

/// 线宽随画布大小变：小样里细一点
fn c_px_scale(pv: f32) -> f32 {
    (1.0 / (pv * 1080.0)).clamp(0.6, 2.0)
}

/// 背景图，宽高是屏幕的像素。纯黑返回空（平台自己涂黑，不用传一大张图）。
/// 有字的时候把图片压暗一点，白字看得清
pub(crate) fn background(style: &PrivacyStyle, width: u32, height: u32) -> Result<Option<RgbaImage>> {
    let (width, height) = (width.max(1), height.max(1));
    let has_text = style.clock || !style.message.trim().is_empty();
    match &style.background {
        PrivacyBackground::Black => Ok(None),
        PrivacyBackground::Preset { index } => {
            // 山脊、细线要清楚：按屏幕大小画，太大的屏幕长边按 2560 画再交给系统放大
            let scale = (1.0f32).min(2560.0 / width.max(height) as f32);
            Ok(Some(render_theme(*index, ((width as f32 * scale) as u32).max(2), ((height as f32 * scale) as u32).max(2), has_text)))
        }
        PrivacyBackground::Image { path } => {
            let mut img = load_cover(path, width, height)?;
            if has_text {
                // 整体压暗一点，字的位置再多压一些
                let (w, h) = img.dimensions();
                let aspect = w as f32 / h as f32;
                for (x, y, p) in img.enumerate_pixels_mut() {
                    let (tx, ty) = ((x as f32 / w as f32 - 0.5) * aspect / 1.6, (y as f32 / h as f32 - 0.5) / 0.5);
                    let shade = 0.72 * (1.0 - 0.3 * (-(tx * tx + ty * ty) * 2.0).exp());
                    for c in &mut p.0[..3] {
                        *c = (*c as f32 * shade) as u8;
                    }
                }
            }
            Ok(Some(img))
        }
    }
}

/// 设置页里的小样：按 w×h 画一张 PNG。纯黑也画（一张黑图）
pub fn thumbnail(background: &PrivacyBackground, w: u32, h: u32) -> Result<Vec<u8>> {
    let img = match background {
        PrivacyBackground::Black => RgbaImage::from_pixel(w.max(1), h.max(1), image::Rgba([0, 0, 0, 255])),
        PrivacyBackground::Preset { index } => render_theme(*index, w, h, true),
        PrivacyBackground::Image { path } => load_cover(path, w, h)?,
    };
    let mut png = Vec::new();
    img.write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)?;
    Ok(png)
}

/// 读图片，等比放大或缩小到盖满 width×height，多出来的从中间裁掉。太大的屏幕按 3840 宽画，系统再放大
fn load_cover(path: &Path, width: u32, height: u32) -> Result<RgbaImage> {
    // 存的时候不带扩展名，格式按内容认
    let img = image::ImageReader::open(path)
        .and_then(|r| r.with_guessed_format())
        .map_err(anyhow::Error::from)
        .and_then(|r| Ok(r.decode()?))
        .with_context(|| format!("读不了隐私屏图片 {}", path.display()))?;
    let scale = (3840.0 / width.max(height) as f64).min(1.0);
    let (w, h) = (((width as f64 * scale) as u32).max(1), ((height as f64 * scale) as u32).max(1));
    Ok(img.resize_to_fill(w, h, image::imageops::FilterType::Triangle).to_rgba8())
}

/// 时钟上显示的字：本地时间的时和分
pub(crate) fn clock_text() -> String {
    chrono::Local::now().format("%H:%M").to_string()
}

/// 时钟下面一行小字：日期和星期
pub(crate) fn date_text() -> String {
    use chrono::Datelike;
    let now = chrono::Local::now();
    let week = ["一", "二", "三", "四", "五", "六", "日"][now.weekday().num_days_from_monday() as usize];
    format!("{}月{}日 星期{week}", now.month(), now.day())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backgrounds() {
        let style = |background| PrivacyStyle { background, clock: false, message: String::new(), blackout: false };
        assert!(background(&style(PrivacyBackground::Black), 1920, 1080).unwrap().is_none());
        // 主题按屏幕大小画
        let g = background(&style(PrivacyBackground::Preset { index: 1 }), 1920, 1080).unwrap().unwrap();
        assert_eq!(g.dimensions(), (1920, 1080));
        // 4K 屏长边不超过 2560
        let g = background(&style(PrivacyBackground::Preset { index: 4 }), 3840, 2160).unwrap().unwrap();
        assert_eq!(g.dimensions(), (2560, 1440));
        // 每个主题都画得出来，而且彼此不一样、不是一片黑
        let mut means = Vec::new();
        for index in 0..PRIVACY_PRESETS {
            let img = render_theme(index, 160, 90, false);
            let sum: u64 = img.pixels().map(|p| p.0[0] as u64 + p.0[1] as u64 + p.0[2] as u64).sum();
            let mean = sum / (160 * 90 * 3);
            // 标志那张本来就是黑底
            assert!(mean > 8 || index == PRIVACY_PRESETS - 1, "主题 {index} 太黑了：{mean}");
            means.push((img.get_pixel(20, 20).0, img.get_pixel(140, 70).0));
        }
        for i in 0..means.len() {
            for j in i + 1..means.len() {
                assert_ne!(means[i], means[j], "主题 {i} 和 {j} 一样");
            }
        }
        // 同一个主题每次画得一样（星星不乱跳）
        assert_eq!(render_theme(4, 200, 100, true), render_theme(4, 200, 100, true));
        // 越界的编号用最后一种
        assert_eq!(render_theme(99, 50, 50, false), render_theme(PRIVACY_PRESETS - 1, 50, 50, false));
        // 有字时中间压暗
        let (plain, dim) = (render_theme(6, 160, 90, false), render_theme(6, 160, 90, true));
        assert!(dim.get_pixel(80, 45).0[0] + 20 < plain.get_pixel(80, 45).0[0]);
        // 小样是 PNG
        let png = thumbnail(&PrivacyBackground::Preset { index: 3 }, 192, 108).unwrap();
        assert_eq!(&png[1..4], b"PNG");
        // 图片铺满：4×2 的图盖到 300×300 上
        let dir = std::env::temp_dir().join(format!("p2pcli-privacy-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("bg.png");
        RgbaImage::from_fn(4, 2, |x, _| if x < 2 { image::Rgba([255, 0, 0, 255]) } else { image::Rgba([0, 0, 255, 255]) }).save(&path).unwrap();
        // 不带扩展名也认得
        let bare = dir.join("bg");
        std::fs::copy(&path, &bare).unwrap();
        let img = background(&style(PrivacyBackground::Image { path: bare.clone() }), 300, 300).unwrap().unwrap();
        assert_eq!(img.dimensions(), (300, 300));
        assert!(img.get_pixel(10, 150).0[0] > 200, "左边是红的");
        assert!(img.get_pixel(290, 150).0[2] > 200, "右边是蓝的");
        // 有字时压暗
        let dim = background(&PrivacyStyle { clock: true, ..style(PrivacyBackground::Image { path: bare.clone() }) }, 300, 300).unwrap().unwrap();
        assert!(dim.get_pixel(10, 150).0[0] < 200);
        // 读不了的图片报错
        assert!(background(&style(PrivacyBackground::Image { path: dir.join("没有.png") }), 10, 10).is_err());
        let _ = std::fs::remove_dir_all(dir);
        assert_eq!(clock_text().len(), 5);
        assert!(date_text().contains("星期"));
    }
}
