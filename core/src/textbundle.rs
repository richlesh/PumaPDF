// SPDX-License-Identifier: AGPL-3.0-or-later
//! TextBundle output: a folder `<name>.textbundle/` holding `text.md`,
//! `info.json` and an `assets/` folder for images.
//! See <http://textbundle.org>.

use crate::markdown::{Asset, Markdown};
use crate::{Error, Result};
use std::path::Path;

/// The `info.json` written into every bundle.
pub const INFO_JSON: &str = "{\"version\":2,\"type\":\"net.daringfireball.markdown\",\
\"transient\":false,\"creatorIdentifier\":\"com.glowingcat.pumapdf\"}\n";

/// Write `markdown` and its images to the folder `dir`.
///
/// An existing non-empty folder (or any existing file) is refused with
/// [`Error::BundleExists`] unless `overwrite` is set. Overwriting replaces
/// `text.md`, `info.json` and the `assets/` folder and leaves any other file
/// in the folder alone. A plain file at `dir` is never replaced.
pub fn write_textbundle(dir: impl AsRef<Path>, markdown: &Markdown, overwrite: bool) -> Result<()> {
    write_parts(dir.as_ref(), &markdown.text, &markdown.assets, overwrite)
}

fn write_parts(dir: &Path, text: &str, assets: &[Asset], overwrite: bool) -> Result<()> {
    if let Some(bad) = assets
        .iter()
        .find(|a| a.name.is_empty() || a.name.contains(['/', '\\']) || a.name.starts_with('.'))
    {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("invalid asset name {:?}", bad.name),
        )
        .into());
    }
    if dir.exists() {
        let non_empty = !dir.is_dir() || std::fs::read_dir(dir)?.next().is_some();
        if non_empty && !overwrite {
            return Err(Error::BundleExists(dir.to_path_buf()));
        }
        if !dir.is_dir() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::AlreadyExists,
                format!("{} is a file, not a folder", dir.display()),
            )
            .into());
        }
    }
    std::fs::create_dir_all(dir)?;
    let assets_dir = dir.join("assets");
    if assets_dir.is_dir() {
        std::fs::remove_dir_all(&assets_dir)?;
    }
    std::fs::create_dir_all(&assets_dir)?;
    for a in assets {
        std::fs::write(assets_dir.join(&a.name), &a.png)?;
    }
    std::fs::write(dir.join("info.json"), INFO_JSON)?;
    std::fs::write(dir.join("text.md"), text)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn md(text: &str, assets: Vec<Asset>) -> Markdown {
        Markdown {
            text: text.into(),
            blocks: Vec::new(),
            assets,
        }
    }

    fn asset(name: &str) -> Asset {
        Asset {
            name: name.into(),
            png: vec![1, 2, 3],
        }
    }

    #[test]
    fn writes_text_info_and_assets() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("doc.textbundle");
        write_textbundle(&dir, &md("# Hi\n", vec![asset("page1-img1.png")]), false).unwrap();
        assert_eq!(
            std::fs::read_to_string(dir.join("text.md")).unwrap(),
            "# Hi\n"
        );
        assert_eq!(
            std::fs::read_to_string(dir.join("info.json")).unwrap(),
            "{\"version\":2,\"type\":\"net.daringfireball.markdown\",\"transient\":false,\
             \"creatorIdentifier\":\"com.glowingcat.pumapdf\"}\n"
        );
        assert_eq!(
            std::fs::read(dir.join("assets/page1-img1.png")).unwrap(),
            vec![1, 2, 3]
        );
    }

    #[test]
    fn a_non_empty_bundle_is_refused_unless_overwriting() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("doc.textbundle");
        write_textbundle(&dir, &md("one", vec![asset("a.png")]), false).unwrap();
        std::fs::write(dir.join("notes.txt"), "mine").unwrap();
        let err = write_textbundle(&dir, &md("two", vec![]), false).unwrap_err();
        assert!(matches!(err, Error::BundleExists(_)), "{err}");
        assert_eq!(std::fs::read_to_string(dir.join("text.md")).unwrap(), "one");

        write_textbundle(&dir, &md("two", vec![asset("b.png")]), true).unwrap();
        assert_eq!(std::fs::read_to_string(dir.join("text.md")).unwrap(), "two");
        assert!(
            !dir.join("assets/a.png").exists(),
            "old assets are replaced"
        );
        assert!(dir.join("assets/b.png").exists());
        assert!(dir.join("notes.txt").exists(), "other files are kept");
    }

    #[test]
    fn an_empty_folder_is_fine_and_bad_asset_names_or_a_file_are_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("e.textbundle");
        std::fs::create_dir(&dir).unwrap();
        write_textbundle(&dir, &md("x", vec![]), false).unwrap();
        let err = write_textbundle(&dir, &md("x", vec![asset("../evil.png")]), true).unwrap_err();
        assert!(matches!(err, Error::Io(_)), "{err}");
        let file = tmp.path().join("f.textbundle");
        std::fs::write(&file, "x").unwrap();
        assert!(write_textbundle(&file, &md("x", vec![]), true).is_err());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "x");
    }
}
