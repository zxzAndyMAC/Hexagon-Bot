use crate::{Error, Result};
use hex_protocol::{AttachmentPurpose, AvatarCrop, MAX_AVATAR_TOTAL_BYTES};
use nix::libc::O_NOFOLLOW;
use std::{
    fs::{File, OpenOptions, Permissions},
    io::{Read, Write},
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    process::{Command, Stdio},
    time::{Duration, Instant},
};
use tempfile::TempDir;

pub(super) fn format(b: &[u8]) -> Option<&'static str> {
    match b {
        [137, 80, 78, 71, 13, 10, 26, 10, ..] => Some("png"),
        [255, 216, 255, ..] => Some("jpeg"),
        [b'G', b'I', b'F', b'8', b'7' | b'9', b'a', ..] => Some("gif"),
        [
            b'R',
            b'I',
            b'F',
            b'F',
            _,
            _,
            _,
            _,
            b'W',
            b'E',
            b'B',
            b'P',
            ..,
        ] => Some("webp"),
        _ => None,
    }
}

pub trait ImageNormalizer {
    fn validate(&self, bytes: &[u8], purpose: AttachmentPurpose) -> Result<()>;
    fn avatar(&self, bytes: &[u8], crop: Option<AvatarCrop>) -> Result<Vec<u8>>;
}
pub struct Sips;
pub(super) struct Decoded {
    dir: TempDir,
    deadline: Instant,
    pub width: u32,
    pub height: u32,
    animated: bool,
}

impl Decoded {
    fn run(&self, args: &[&str]) -> Result<String> {
        if Instant::now() >= self.deadline {
            return Err(Error::Timeout);
        }
        let mut child = Command::new("/usr/bin/sips")
            .env_clear()
            .current_dir(self.dir.path())
            .env("TMPDIR", self.dir.path())
            .env("HOME", self.dir.path())
            .args(args)
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .stdout(Stdio::piped())
            .spawn()?;
        loop {
            match child.try_wait() {
                Ok(Some(status)) if status.success() => break,
                Ok(Some(_)) => return Err(Error::Invalid),
                Ok(None) if Instant::now() < self.deadline => {
                    std::thread::sleep(Duration::from_millis(5))
                }
                _ => {
                    let _ = child.kill();
                    child.wait()?;
                    return Err(Error::Timeout);
                }
            }
        }
        let mut output = String::new();
        child
            .stdout
            .take()
            .ok_or(Error::Invalid)?
            .take(4096)
            .read_to_string(&mut output)?;
        Ok(output)
    }
    fn output(&self, name: &str) -> Result<File> {
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(O_NOFOLLOW)
            .open(self.dir.path().join(name))?;
        let m = file.metadata()?;
        if !m.is_file() || m.len() == 0 || m.len() > 128 * 1024 * 1024 {
            return Err(Error::Invalid);
        }
        Ok(file)
    }
    pub fn open(bytes: &[u8], purpose: AttachmentPurpose) -> Result<Self> {
        Self::open_until(bytes, purpose, Instant::now() + Duration::from_secs(10))
    }
    fn open_until(bytes: &[u8], purpose: AttachmentPurpose, deadline: Instant) -> Result<Self> {
        if Instant::now() >= deadline {
            return Err(Error::Timeout);
        }
        if bytes.len() > 20 * 1024 * 1024 {
            return Err(Error::Invalid);
        }
        let kind = format(bytes).ok_or(Error::Invalid)?;
        if (kind == "png" && !bytes.ends_with(b"IEND\xaeB`\x82"))
            || (kind == "jpeg" && !bytes.ends_with(&[255, 217]))
            || (kind == "gif" && !bytes.ends_with(b";"))
            || (kind == "webp"
                && u32::from_le_bytes(bytes[4..8].try_into().map_err(|_| Error::Invalid)?) as usize
                    + 8
                    != bytes.len())
        {
            return Err(Error::Invalid);
        }
        let dir = tempfile::Builder::new()
            .permissions(Permissions::from_mode(0o700))
            .tempdir()?;
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .custom_flags(O_NOFOLLOW)
            .mode(0o600)
            .open(dir.path().join("in.bin"))?
            .write_all(bytes)?;
        let mut img = Self {
            dir,
            deadline,
            width: 0,
            height: 0,
            animated: false,
        };
        let out = img.run(&[
            "-g",
            "format",
            "-g",
            "pixelWidth",
            "-g",
            "pixelHeight",
            "in.bin",
        ])?;
        let field = |key: &str| {
            out.lines()
                .find_map(|l| l.trim().strip_prefix(key))
                .ok_or(Error::Invalid)
        };
        if field("format: ")? != kind {
            return Err(Error::Invalid);
        }
        img.width = field("pixelWidth: ")?.parse().map_err(|_| Error::Invalid)?;
        img.height = field("pixelHeight: ")?
            .parse()
            .map_err(|_| Error::Invalid)?;
        let (w, h) = (img.width, img.height);
        let max_side = match purpose {
            AttachmentPurpose::AvatarUpload => 8000,
            AttachmentPurpose::ComposerAttachment => 16384,
            AttachmentPurpose::VoiceAudio => return Err(Error::Invalid),
        };
        if w == 0 || h == 0 || w.max(h) > max_side || w * h > 24_000_000 {
            return Err(Error::Invalid);
        }
        if kind == "gif" {
            img.animated = super::gif::check(bytes, |frame| {
                let input = img.dir.path().join("frame.gif");
                OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .custom_flags(O_NOFOLLOW)
                    .mode(0o600)
                    .open(&input)?
                    .write_all(frame)?;
                img.run(&["-s", "format", "png", "frame.gif", "-o", "frame.png"])?;
                let mut head = [0; 24];
                img.output("frame.png")?.read_exact(&mut head)?;
                dimensions(&head)?;
                std::fs::remove_file(input)?;
                std::fs::remove_file(img.dir.path().join("frame.png"))?;
                Ok(())
            })?;
        }
        // Force a raster conversion even for PNG input. Metadata alone never proves decodability.
        img.run(&[
            "-s",
            "format",
            "png",
            "-z",
            &h.to_string(),
            &w.to_string(),
            "in.bin",
            "-o",
            "decoded.png",
        ])?;
        let mut header = [0; 24];
        img.output("decoded.png")?.read_exact(&mut header)?;
        if dimensions(&header)? != (w, h) {
            return Err(Error::Invalid);
        }
        Ok(img)
    }
    pub fn png(&self, name: &str, cap: u64) -> Result<Vec<u8>> {
        let mut b = Vec::new();
        self.output(name)?.take(cap + 1).read_to_end(&mut b)?;
        if b.len() as u64 > cap {
            return Err(Error::Invalid);
        }
        dimensions(&b)?;
        // Drop metadata, including any embedded EXIF, profiles and textual chunks.
        let mut png = b[..8].to_vec();
        let mut chunks = &b[8..];
        let mut data = false;
        while chunks.len() >= 12 {
            let len = number(chunks)? as usize + 12;
            let chunk = chunks.get(..len).ok_or(Error::Invalid)?;
            match &chunk[4..8] {
                b"IHDR" | b"PLTE" | b"tRNS" | b"IDAT" | b"IEND" => png.extend_from_slice(chunk),
                _ => {}
            }
            data |= &chunk[4..8] == b"IDAT" && len > 12;
            chunks = &chunks[len..];
        }
        if !data || !chunks.is_empty() || !png.ends_with(b"IEND\xaeB`\x82") {
            return Err(Error::Invalid);
        }
        Ok(png)
    }
}
fn number(b: &[u8]) -> Result<u32> {
    Ok(u32::from_be_bytes(
        b.get(..4)
            .ok_or(Error::Invalid)?
            .try_into()
            .map_err(|_| Error::Invalid)?,
    ))
}
pub(super) fn dimensions(b: &[u8]) -> Result<(u32, u32)> {
    if format(b) != Some("png") || b.len() < 24 || &b[12..16] != b"IHDR" {
        return Err(Error::Invalid);
    }
    Ok((number(&b[16..])?, number(&b[20..])?))
}
fn square(w: u32, h: u32, crop: Option<AvatarCrop>) -> Result<(u32, u32, u32)> {
    let side = w.min(h);
    let Some(AvatarCrop { x, y, size }) = crop else {
        return Ok(((w - side) / 2, (h - side) / 2, side));
    };
    if !((0.0..1.0).contains(&x) && (0.0..1.0).contains(&y) && size > 0. && size <= 1.) {
        return Err(Error::Invalid);
    }
    let x = (x * w as f32).round() as u32;
    let y = (y * h as f32).round() as u32;
    let s = (size * side as f32).round() as u32;
    if s == 0 || x >= w || y >= h || x + s > w + 1 || y + s > h + 1 {
        return Err(Error::Invalid);
    }
    Ok((x, y, s.min(w - x).min(h - y)))
}
impl ImageNormalizer for Sips {
    fn validate(&self, bytes: &[u8], purpose: AttachmentPurpose) -> Result<()> {
        Decoded::open(bytes, purpose).map(drop)
    }
    fn avatar(&self, bytes: &[u8], crop: Option<AvatarCrop>) -> Result<Vec<u8>> {
        let img = Decoded::open(bytes, AttachmentPurpose::AvatarUpload)?;
        let (w, h) = (img.width, img.height);
        let (mut x, y, s) = square(w, h, crop)?;
        let cap = MAX_AVATAR_TOTAL_BYTES;
        if crop.is_none() && img.animated {
            if bytes.len() as u64 > cap {
                return Err(Error::Invalid);
            }
            return Ok(bytes.to_vec());
        }
        if s == w && s == h {
            return img.png("decoded.png", cap);
        }
        // sips treats a zero horizontal offset as implicit centering or a no-op.
        let input = if x == 0 {
            img.run(&[
                "-p",
                &h.to_string(),
                &(w + 2).to_string(),
                "decoded.png",
                "-o",
                "padded.png",
            ])?;
            img.output("padded.png")?;
            x = 1;
            "padded.png"
        } else {
            "decoded.png"
        };
        img.run(&[
            "-c",
            &s.to_string(),
            &s.to_string(),
            "--cropOffset",
            &y.to_string(),
            &x.to_string(),
            input,
            "-o",
            "out.png",
        ])?;
        let out = img.png("out.png", cap)?;
        if dimensions(&out)? != (s, s) {
            return Err(Error::Invalid);
        }
        Ok(out)
    }
}
impl Decoded {
    pub fn fit(&self, max_side: u32, cap: u64) -> Result<Vec<u8>> {
        let mut side = self.width.max(self.height).min(max_side);
        for step in 0..10 {
            let name = if side == self.width.max(self.height) {
                "decoded.png".to_owned()
            } else {
                let name = format!("fit{step}.png");
                let longest = self.width.max(self.height);
                let scale = |n: u32| ((n * side + longest / 2) / longest).max(1).to_string();
                self.run(&[
                    "-z",
                    &scale(self.height),
                    &scale(self.width),
                    "decoded.png",
                    "-o",
                    &name,
                ])?;
                name
            };
            if self.output(&name)?.metadata()?.len() <= cap {
                let png = self.png(&name, cap)?;
                let (w, h) = dimensions(&png)?;
                if w == 0 || h == 0 || w.max(h) > side {
                    return Err(Error::Invalid);
                }
                return Ok(png);
            }
            side = side * 3 / 4;
            if side == 0 {
                break;
            }
        }
        Err(Error::Invalid)
    }
}

impl Sips {
    pub(super) fn remote_avatar(bytes: &[u8], deadline: Instant) -> Result<Vec<u8>> {
        const CAP: u64 = 128 * 1024;
        if bytes.len() as u64 > CAP || !hex_agent::live::github_http::valid_avatar(bytes) {
            return Err(Error::Invalid);
        }
        let deadline = deadline.min(Instant::now() + Duration::from_secs(10));
        let img = Decoded::open_until(bytes, AttachmentPurpose::AvatarUpload, deadline)?;
        let input = if img.width == img.height {
            "decoded.png"
        } else {
            let side = img.width.min(img.height).to_string();
            img.run(&["-c", &side, &side, "decoded.png", "-o", "square.png"])?;
            img.output("square.png")?;
            "square.png"
        };
        img.run(&["-z", "128", "128", input, "-o", "avatar.png"])?;
        let png = img.png("avatar.png", CAP)?;
        if dimensions(&png)? != (128, 128) || Instant::now() >= deadline {
            return Err(Error::Invalid);
        }
        Ok(png)
    }

    pub(crate) fn edit_png(
        png: &[u8],
        edit: impl FnOnce(&mut [u8], u32, u32) -> Result<()>,
    ) -> Result<Vec<u8>> {
        const CAP: u64 = 5 * 1024 * 1024;
        let (w, h) = dimensions(png)?;
        if png.len() as u64 > CAP || w == 0 || h == 0 || w.saturating_mul(h) > 4_000_000 {
            return Err(Error::Invalid);
        }
        let img = Decoded::open(png, AttachmentPurpose::ComposerAttachment)?;
        if (img.width, img.height) != (w, h) {
            return Err(Error::Invalid);
        }
        img.run(&["-s", "format", "bmp", "decoded.png", "-o", "canvas.bmp"])?;
        let mut bmp = Vec::new();
        img.output("canvas.bmp")?
            .take(16_004_097)
            .read_to_end(&mut bmp)?;
        edit(&mut bmp, w, h)?;
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .custom_flags(O_NOFOLLOW)
            .open(img.dir.path().join("marked.bmp"))?
            .write_all(&bmp)?;
        img.run(&["-s", "format", "png", "marked.bmp", "-o", "marked.png"])?;
        let output = img.png("marked.png", CAP)?;
        if dimensions(&output)? != (w, h) {
            return Err(Error::Invalid);
        }
        Ok(output)
    }

    #[cfg(test)]
    pub(crate) fn test_frame() -> Result<String> {
        let pixel = super::chunks::decode_base64(
            "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=",
        )?;
        let img = Decoded::open(&pixel, AttachmentPurpose::ComposerAttachment)?;
        img.run(&["-z", "1200", "1600", "decoded.png", "-o", "page.png"])?;
        super::chunks::base64(&img.png("page.png", 5 * 1024 * 1024)?)
    }
}
