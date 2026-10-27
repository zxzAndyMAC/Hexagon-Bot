//! 附件图片的发送前适配（ADR 0103，2026-10-26 负责人裁决「图片不限额」）。
//!
//! 暂存不再限张数与体量；发送时才按供应商口径收敛：单图超体量或超边长 → 降采样重编码，
//! 超单次请求预算（张数 / 总字节）的图 → 路径文本 + `attachments_degraded`（reason=request_limit）。
//! 被否决：暂存时就拒（旧票 03 的 5MB/4 张闸）——负责人要整批拖进来，Agent 再按需 fs_read。

use image::{DynamicImage, ImageFormat};

/// 单图送模型的体量上限（原始字节）。Anthropic 的 5MB 是按 base64 量的（2026-10-26 评审），
/// 原始字节 ×4/3 才是上线体积，故取 5MiB×3/4，再留 1KiB 余量给取整。
pub(crate) const IMG_SEND_CAP: usize = 5 * 1024 * 1024 * 3 / 4 - 1024;
/// 单图最长边上限：超过的供应商直接 400（Anthropic 8000px），统一缩到此内。
pub(crate) const IMG_MAX_DIM: u32 = 8000;
/// 单次请求的图片张数预算（Anthropic 多图请求 >20 张即收紧单图尺寸，取 20 一档）。
pub(crate) const REQUEST_MAX_IMAGES: usize = 20;
/// 单次请求的图片总字节预算（请求体上限约 32MB，base64 膨胀 4/3 后仍留余量）。
pub(crate) const REQUEST_IMAGE_BYTES: usize = 20 * 1024 * 1024;

/// 原样可送就原样返回；否则解码 → 等比缩小 → 重编码（有透明通道出 PNG，否则 JPEG），
/// 直到落进 `cap`。解码失败或缩到 64px 仍超限返回 None（调用方降级为路径文本）。
pub(crate) fn fit(bytes: &[u8], media_type: &str, cap: usize) -> Option<(Vec<u8>, String)> {
    // 头部读不出尺寸但体量在限内：原样放行，由供应商判（与旧票 03 口径一致）。
    let dims = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .ok()
        .and_then(|r| r.into_dimensions().ok());
    if bytes.len() <= cap && dims.is_none_or(|(w, h)| w.max(h) <= IMG_MAX_DIM) {
        return Some((bytes.to_vec(), media_type.to_string()));
    }
    let img = image::load_from_memory(bytes).ok()?;
    let alpha = img.color().has_alpha();
    // 首轮按体量比例的平方根估缩放，之后每轮再缩 3/4。
    let ratio = (cap as f64 / bytes.len() as f64).sqrt().min(1.0) * 0.9;
    let mut side = ((img.width().max(img.height()) as f64) * ratio) as u32;
    side = side.min(IMG_MAX_DIM);
    for _ in 0..8 {
        if side < 64 {
            return None;
        }
        let out = encode(
            &img.resize(side, side, image::imageops::FilterType::Triangle),
            alpha,
        )?;
        if out.0.len() <= cap {
            return Some(out);
        }
        side = side * 3 / 4;
    }
    None
}

/// 附件区 / 放大层的预览上限：小图原样，大图缩到最长边 1600 再编码。
const PREVIEW_MAX_DIM: u32 = 1600;
const PREVIEW_MAX_BYTES: usize = 2 * 1024 * 1024;

/// 界面预览用 data URL（宿主选择框 / 拖放给的是路径，界面拿不到字节）。
/// 解码失败时退回原字节——预览坏一张不挡附件本身。
pub(crate) fn preview_data_url(bytes: &[u8], media_type: &str) -> String {
    use base64::Engine;
    let small = |b: &[u8], mt: &str| {
        format!(
            "data:{mt};base64,{}",
            base64::engine::general_purpose::STANDARD.encode(b)
        )
    };
    if bytes.len() <= PREVIEW_MAX_BYTES {
        let dims = image::ImageReader::new(std::io::Cursor::new(bytes))
            .with_guessed_format()
            .ok()
            .and_then(|r| r.into_dimensions().ok());
        if dims.is_none_or(|(w, h)| w.max(h) <= PREVIEW_MAX_DIM) {
            return small(bytes, media_type);
        }
    }
    image::load_from_memory(bytes)
        .ok()
        .and_then(|img| {
            let alpha = img.color().has_alpha();
            encode(
                &img.resize(
                    PREVIEW_MAX_DIM,
                    PREVIEW_MAX_DIM,
                    image::imageops::FilterType::Triangle,
                ),
                alpha,
            )
        })
        .map(|(b, mt)| small(&b, &mt))
        // 2026-10-26 评审：曾回退成整张原图的 data URL——几十 MB 解不开的文件整串过 IPC。
        // 解不开就不给预览（UI 显示占位），只有本就小的原图才原样回传。
        .unwrap_or_else(|| {
            if bytes.len() <= PREVIEW_MAX_BYTES {
                small(bytes, media_type)
            } else {
                String::new()
            }
        })
}

fn encode(img: &DynamicImage, alpha: bool) -> Option<(Vec<u8>, String)> {
    let mut buf = std::io::Cursor::new(Vec::new());
    if alpha {
        img.write_to(&mut buf, ImageFormat::Png).ok()?;
        Some((buf.into_inner(), "image/png".into()))
    } else {
        // JPEG 不收 alpha；先转 RGB8，避免 Rgba 输入直接报错。
        let rgb = DynamicImage::ImageRgb8(img.to_rgb8());
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut buf, 85)
            .encode_image(&rgb)
            .ok()?;
        Some((buf.into_inner(), "image/jpeg".into()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn noisy_png(w: u32, h: u32) -> Vec<u8> {
        // 伪随机噪点：PNG 压不动，体量随边长线性涨，才测得到缩放。
        let mut s: u32 = 0x9e37_79b9;
        let img = image::RgbImage::from_fn(w, h, |_, _| {
            s ^= s << 13;
            s ^= s >> 17;
            s ^= s << 5;
            image::Rgb([s as u8, (s >> 8) as u8, (s >> 16) as u8])
        });
        let mut buf = std::io::Cursor::new(Vec::new());
        DynamicImage::ImageRgb8(img)
            .write_to(&mut buf, ImageFormat::Png)
            .unwrap();
        buf.into_inner()
    }

    #[test]
    fn small_image_passes_through_untouched() {
        let png = noisy_png(32, 32);
        let (out, mt) = fit(&png, "image/png", IMG_SEND_CAP).unwrap();
        assert_eq!(out, png);
        assert_eq!(mt, "image/png");
    }

    #[test]
    fn oversized_image_is_downscaled_under_cap() {
        let png = noisy_png(600, 600);
        let cap = png.len() / 4;
        let (out, mt) = fit(&png, "image/png", cap).unwrap();
        assert!(out.len() <= cap, "{} > {cap}", out.len());
        assert_eq!(mt, "image/jpeg", "无透明通道重编码为 JPEG");
        assert!(image::load_from_memory(&out).is_ok());
    }

    /// 2026-10-26 评审：Anthropic 按 base64 量 5MB，原始字节上限须留出 4/3 膨胀。
    #[test]
    fn send_cap_fits_five_mib_after_base64() {
        assert!(IMG_SEND_CAP.div_ceil(3) * 4 <= 5 * 1024 * 1024);
    }

    /// 2026-10-26 评审：解不开的大文件曾整串回传成预览 data URL。
    #[test]
    fn undecodable_large_bytes_get_no_preview() {
        let mut fake = b"\x89PNG\r\n\x1a\n".to_vec();
        fake.resize(PREVIEW_MAX_BYTES + 1, 0);
        assert_eq!(preview_data_url(&fake, "image/png"), "");
    }

    #[test]
    fn undecodable_bytes_yield_none() {
        let mut fake = b"\x89PNG\r\n\x1a\n".to_vec();
        fake.resize(4096, 0);
        assert!(fit(&fake, "image/png", 1024).is_none());
    }
}
