// SPDX-License-Identifier: AGPL-3.0-or-later
//! Password protection with MuPDF. PDFium opens encrypted PDFs and keeps
//! their encryption when it saves them; these helpers add or remove it.

use crate::Result;
use mupdf::pdf::document::{Encryption, Permission};
use mupdf::pdf::{PdfDocument, PdfWriteOptions};

/// Write `pdf` (unencrypted bytes) encrypted with AES-256. `user` is the
/// password needed to open it; `owner` (or `user` when empty) unlocks
/// editing. All permissions are granted to users who open it.
pub fn encrypt(pdf: &[u8], user: &str, owner: &str) -> Result<Vec<u8>> {
    let doc = PdfDocument::from_bytes(pdf)?;
    let mut options = PdfWriteOptions::default();
    options
        .set_encryption(Encryption::Aes256)
        .set_permissions(Permission::all())
        .set_user_password(user)
        .set_owner_password(if owner.is_empty() { user } else { owner })
        .set_garbage_level(1);
    let mut out = Vec::new();
    doc.write_to_with_options(&mut out, options)?;
    Ok(out)
}

/// An unencrypted copy of `pdf`, opened with `password`. Redaction works
/// on such a copy, and its result is not encrypted.
pub fn decrypt(pdf: &[u8], password: &str) -> Result<Vec<u8>> {
    let mut doc = PdfDocument::from_bytes(pdf)?;
    if doc.needs_password()? && !doc.authenticate(password)? {
        return Err(crate::Error::WrongPassword);
    }
    let mut options = PdfWriteOptions::default();
    options
        .set_encryption(Encryption::None)
        .set_garbage_level(1);
    let mut out = Vec::new();
    doc.write_to_with_options(&mut out, options)?;
    Ok(out)
}

/// Whether `pdf` needs a password to open.
pub fn is_encrypted(pdf: &[u8]) -> bool {
    pumapdf_core::Document::from_bytes(pdf.to_vec(), None).is_err()
}

#[cfg(test)]
mod tests {
    use super::*;
    use pumapdf_core::document::testing::{numbered_pdf, page_numbers};
    use pumapdf_core::Document;

    #[test]
    fn an_encrypted_pdf_needs_its_password_and_keeps_its_pages() {
        let plain = numbered_pdf(2).to_bytes().unwrap();
        let locked = encrypt(&plain, "s3cret", "").unwrap();
        assert!(Document::from_bytes(locked.clone(), None).is_err());
        assert!(Document::from_bytes(locked.clone(), Some("wrong")).is_err());
        let doc = Document::from_bytes(locked.clone(), Some("s3cret")).unwrap();
        assert_eq!(page_numbers(&doc), vec![1, 2]);
        assert!(is_encrypted(&locked));
        assert!(!is_encrypted(&plain));
    }

    #[test]
    fn pdfium_keeps_the_encryption_when_it_saves() {
        let locked = encrypt(&numbered_pdf(1).to_bytes().unwrap(), "pw", "").unwrap();
        let saved = Document::from_bytes(locked, Some("pw"))
            .unwrap()
            .to_bytes()
            .unwrap();
        assert!(Document::from_bytes(saved.clone(), None).is_err());
        assert_eq!(
            page_numbers(&Document::from_bytes(saved, Some("pw")).unwrap()),
            vec![1]
        );
    }

    #[test]
    fn decrypt_removes_the_password() {
        let locked = encrypt(&numbered_pdf(2).to_bytes().unwrap(), "pw", "").unwrap();
        assert!(decrypt(&locked, "nope").is_err());
        let open = decrypt(&locked, "pw").unwrap();
        assert_eq!(
            page_numbers(&Document::from_bytes(open, None).unwrap()),
            vec![1, 2]
        );
    }
}
