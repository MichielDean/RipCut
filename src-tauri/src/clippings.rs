//! Clipping save: writing the selected entry out as a dated clipping file.
//!
//! Owns file naming and content kind; walk-state supplies the entry and the
//! destination directory through its interface.

use std::path::{Path, PathBuf};

/// Write a text entry as `Clipping <stamp>.txt`; returns the written path.
pub fn save_text(dir: &Path, content: &str) -> Option<PathBuf> {
    let stamp = chrono::Local::now().format("%Y-%m-%d %H.%M.%S");
    let path = dir.join(format!("Clipping {stamp}.txt"));
    std::fs::write(&path, content).ok()?;
    Some(path)
}

/// Copy an image entry's PNG as `Clipping <stamp>.png`; returns the written path.
pub fn save_image(dir: &Path, source: &Path) -> Option<PathBuf> {
    let stamp = chrono::Local::now().format("%Y-%m-%d %H.%M.%S");
    let path = dir.join(format!("Clipping {stamp}.png"));
    std::fs::copy(source, &path).ok()?;
    Some(path)
}

#[cfg(test)]
fn make_png(width: u32, height: u32) -> Vec<u8> {
    let img = image::RgbaImage::new(width, height);
    let mut bytes = Vec::new();
    image::DynamicImage::ImageRgba8(img)
        .write_to(
            &mut std::io::Cursor::new(&mut bytes),
            image::ImageFormat::Png,
        )
        .unwrap();
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;

    fn save_dir(label: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("ripcut-clip-{label}"));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn text_entry_writes_a_dated_text_clipping() {
        let dir = save_dir("text");
        let saved = save_text(&dir, "clipping body").unwrap();
        assert_eq!(std::fs::read_to_string(&saved).unwrap(), "clipping body");
        assert!(saved.to_string_lossy().ends_with(".txt"));
        assert!(
            saved
                .file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("Clipping ")
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn image_entry_copies_the_png_as_a_clipping() {
        let dir = save_dir("image");
        let images = dir.join("images");
        std::fs::create_dir_all(&images).unwrap();
        let bytes = make_png(2, 2);
        let source = images.join("src.png");
        std::fs::write(&source, &bytes).unwrap();
        let saved = save_image(&dir, &source).unwrap();
        assert!(saved.to_string_lossy().ends_with(".png"));
        assert_eq!(std::fs::read(&saved).unwrap(), bytes);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
