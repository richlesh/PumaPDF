// SPDX-License-Identifier: AGPL-3.0-or-later
//! AcroForm fields: list, fill and flatten.
//!
//! `pdfium-render`'s form API can read fields but cannot set a combo or list
//! box value, cannot select a radio button that is currently off, and writes
//! values without regenerating appearance streams (so other viewers and a
//! flatten would show the old text). This module therefore drives PDFium's
//! form-fill module directly, the way a viewer does: focus the widget, type
//! into it or click it, then release focus. PDFium rebuilds each field's
//! appearance stream when focus is lost. Each operation works on a copy of
//! the document loaded in its own PDFium form environment and then replaces
//! the [`Document`]'s contents with the saved result, so it costs one
//! save and reload of the file.
//!
//! What does not work:
//! - **XFA forms** (`/XFA` in the AcroForm, produced by Adobe LiveCycle) are
//!   not supported: this PDFium build has no XFA, so only the AcroForm
//!   fields of such a file are seen, and XFA-only files show no fields.
//! - **Signature fields** are listed but cannot be filled or signed, and
//!   push buttons are listed but do nothing (no JavaScript runs).
//! - **JavaScript** calculations, formatting and validation scripts are not
//!   run, so computed fields keep their stored value.
//! - Password-protected documents cannot be edited here: PumaPDF does not
//!   keep the password, and the document is re-opened from its saved bytes.
//! - A radio group is listed once, with the rectangle of its first widget.

use crate::{Document, Error, Rect, Result};
use pdfium_render::prelude::*;
use std::ffi::c_void;
use std::os::raw::{c_int, c_ulong};

/// The kind of an AcroForm field.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FieldKind {
    Text,
    Checkbox,
    Radio,
    ComboBox,
    ListBox,
    Signature,
    PushButton,
}

impl FieldKind {
    /// A lower-case label such as `checkbox` or `combo`.
    pub fn label(self) -> &'static str {
        match self {
            FieldKind::Text => "text",
            FieldKind::Checkbox => "checkbox",
            FieldKind::Radio => "radio",
            FieldKind::ComboBox => "combo",
            FieldKind::ListBox => "list",
            FieldKind::Signature => "signature",
            FieldKind::PushButton => "button",
        }
    }
}

/// One form field as listed by [`Document::form_fields`].
#[derive(Debug, Clone, PartialEq)]
pub struct FormField {
    /// Zero-based page of the field (of its first widget).
    pub page: usize,
    /// The field's full name, such as `address.street`.
    pub name: String,
    pub kind: FieldKind,
    /// Text fields: the text. Checkboxes: the export value (usually `Yes`)
    /// when checked, otherwise `None`. Radio groups: the export value of the
    /// selected button, or `None`. Choice fields: the label of the first
    /// selected option.
    pub value: Option<String>,
    /// Choice fields: the option labels. Radio groups: the export value of
    /// each button, in order. Empty for other kinds.
    pub options: Vec<String>,
    pub read_only: bool,
    /// The widget's rectangle in points, in page space (origin bottom left).
    pub rect: Rect,
}

/// One form control on a page, as [`Document::form_widgets`] lists it. Unlike
/// a [`FormField`], each button of a radio group is its own entry.
#[derive(Debug, Clone, PartialEq)]
pub struct FormWidget {
    /// Zero-based page.
    pub page: usize,
    /// The field's full name.
    pub name: String,
    pub kind: FieldKind,
    /// Checkboxes and radio buttons: the value this control stands for.
    pub export: Option<String>,
    /// Checkboxes and radio buttons: whether it is on.
    pub checked: bool,
    /// Text fields: the text. Choice fields: the selected option, if any.
    pub value: Option<String>,
    /// Choice fields: the option labels.
    pub options: Vec<String>,
    pub read_only: bool,
    /// Text fields: whether the text may run over several lines.
    pub multiline: bool,
    /// The control's box in page space (points, origin bottom left).
    pub rect: Rect,
}

/// A value to store in a field with [`Document::set_field`].
#[derive(Debug, Clone, PartialEq)]
pub enum FieldValue {
    /// Text fields, and editable combo boxes.
    Text(String),
    /// Checkboxes.
    Checked(bool),
    /// A choice by option text (combo and list boxes) or export value
    /// (radio groups).
    Choice(String),
}

impl Document {
    /// Every AcroForm field in page order. Radio buttons of one group are one
    /// entry. A document without a form returns an empty list.
    pub fn form_fields(&self) -> Result<Vec<FormField>> {
        let raw = Raw::open(self.to_bytes()?)?;
        let mut fields: Vec<FormField> = Vec::new();
        raw.for_each_widget(|_, w| {
            if w.kind == FieldKind::Radio {
                if let Some(f) = fields
                    .iter_mut()
                    .find(|f| f.kind == FieldKind::Radio && f.name == w.name)
                {
                    f.options.extend(w.export.clone());
                    if f.value.is_none() && w.checked {
                        f.value = w.export.clone();
                    }
                    return Ok(());
                }
            }
            fields.push(w.to_field());
            Ok(())
        })?;
        Ok(fields)
    }

    /// Every form control, one per widget, in page order. A document without
    /// a form returns an empty list.
    pub fn form_widgets(&self) -> Result<Vec<FormWidget>> {
        self.widgets_in(None)
    }

    /// The form controls of one page (zero-based); see
    /// [`Document::form_widgets`].
    pub fn form_widgets_on(&self, page: usize) -> Result<Vec<FormWidget>> {
        self.widgets_in(Some(page))
    }

    fn widgets_in(&self, page: Option<usize>) -> Result<Vec<FormWidget>> {
        let raw = Raw::open(self.to_bytes()?)?;
        let pages = match page {
            Some(p) if p < raw.page_count() => p..p + 1,
            Some(_) => 0..0,
            None => 0..raw.page_count(),
        };
        let mut out = Vec::new();
        raw.for_each_widget_in(pages, |_, w| {
            let value = match w.kind {
                FieldKind::ComboBox | FieldKind::ListBox => w
                    .options
                    .iter()
                    .find(|(_, sel)| *sel)
                    .map(|(l, _)| l.clone())
                    .or_else(|| w.value.clone()),
                FieldKind::Text => w.value.clone(),
                _ => None,
            };
            out.push(FormWidget {
                page: w.page,
                name: w.name.clone(),
                kind: w.kind,
                export: w.export.clone(),
                checked: w.checked,
                value,
                options: w.options.iter().map(|(l, _)| l.clone()).collect(),
                read_only: w.read_only,
                multiline: w.multiline,
                rect: w.rect,
            });
            Ok(())
        })?;
        Ok(out)
    }

    /// Set one field's value. See [`Document::set_fields`].
    pub fn set_field(&mut self, name: &str, value: FieldValue) -> Result<()> {
        self.set_fields(&[(name, value)])
    }

    /// Set several fields in one pass; nothing changes if one fails. A value
    /// of the wrong kind is converted where that is unambiguous
    /// (`Text("yes")` checks a checkbox; `Choice` into a text field is the
    /// text). Read-only fields, signatures and push buttons are refused. An
    /// option that does not exist is refused for list boxes, radio groups and
    /// non-editable combo boxes.
    ///
    /// The values and regenerated appearance streams are stored in the
    /// document, so they survive saving and reopening and show in any viewer.
    pub fn set_fields(&mut self, values: &[(&str, FieldValue)]) -> Result<()> {
        let raw = Raw::open(self.to_bytes()?)?;
        // Read every widget first: PDFium reports a radio button's export
        // value as empty once an earlier click has changed its siblings.
        let mut widgets = Vec::new();
        raw.for_each_widget(|_, w| {
            widgets.push(w.clone());
            Ok(())
        })?;
        for (name, value) in values {
            let group: Vec<&Widget> = widgets.iter().filter(|w| w.name == *name).collect();
            if group.is_empty() {
                return Err(Error::NoSuchField((*name).to_string()));
            }
            let mut radio_matched = false;
            for w in &group {
                radio_matched |= raw.apply(w, value)?;
            }
            if group[0].kind == FieldKind::Radio && !radio_matched {
                if let FieldValue::Text(t) | FieldValue::Choice(t) = value {
                    return Err(Error::BadFieldValue {
                        field: (*name).to_string(),
                        reason: format!("no radio button with export value {t:?}"),
                    });
                }
            }
        }
        *self = Document::from_bytes(raw.save()?, None)?;
        Ok(())
    }

    /// Draw every form field and other annotation with an appearance into the
    /// page content and remove them, so the values can no longer be edited.
    /// Page links are removed too.
    pub fn flatten_forms(&mut self) -> Result<()> {
        let raw = Raw::open(self.to_bytes()?)?;
        raw.flatten_all()?;
        *self = Document::from_bytes(raw.save()?, None)?;
        Ok(())
    }
}

/// A widget annotation as read through PDFium.
#[derive(Clone)]
struct Widget {
    page: usize,
    annot: c_int,
    name: String,
    kind: FieldKind,
    value: Option<String>,
    export: Option<String>,
    checked: bool,
    options: Vec<(String, bool)>,
    read_only: bool,
    editable_combo: bool,
    multiline: bool,
    rect: Rect,
}

impl Widget {
    fn to_field(&self) -> FormField {
        let value = match self.kind {
            FieldKind::Checkbox | FieldKind::Radio => {
                self.checked.then(|| self.export.clone()).flatten()
            }
            FieldKind::ComboBox | FieldKind::ListBox => self
                .options
                .iter()
                .find(|(_, sel)| *sel)
                .map(|(l, _)| l.clone())
                .or_else(|| self.value.clone()),
            FieldKind::Text => self.value.clone(),
            _ => None,
        };
        let options = match self.kind {
            FieldKind::Radio => self.export.iter().cloned().collect(),
            _ => self.options.iter().map(|(l, _)| l.clone()).collect(),
        };
        FormField {
            page: self.page,
            name: self.name.clone(),
            kind: self.kind,
            value,
            options,
            read_only: self.read_only,
            rect: self.rect,
        }
    }
}

/// A PDF loaded straight into PDFium with a form-fill environment. Closed on
/// drop.
struct Raw {
    b: &'static dyn PdfiumLibraryBindings,
    doc: FPDF_DOCUMENT,
    form: FPDF_FORMHANDLE,
    // PDFium keeps pointers into these until the document is closed.
    _bytes: Vec<u8>,
    _info: Box<FPDF_FORMFILLINFO>,
}

/// An open page, closed on drop.
struct RawPage<'a> {
    raw: &'a Raw,
    page: FPDF_PAGE,
}

impl Drop for RawPage<'_> {
    fn drop(&mut self) {
        unsafe {
            self.raw.b.FORM_OnBeforeClosePage(self.page, self.raw.form);
            self.raw.b.FPDF_ClosePage(self.page);
        }
    }
}

impl Drop for Raw {
    fn drop(&mut self) {
        unsafe {
            self.b.FPDFDOC_ExitFormFillEnvironment(self.form);
            self.b.FPDF_CloseDocument(self.doc);
        }
    }
}

/// `FPDF_ANNOT_WIDGET`.
const WIDGET: FPDF_ANNOTATION_SUBTYPE = 20;
const FLAG_READ_ONLY: c_int = 1;
const FLAG_COMBO_EDIT: c_int = 1 << 18;
const FLAG_MULTILINE: c_int = 1 << 12;

impl Raw {
    fn open(bytes: Vec<u8>) -> Result<Self> {
        let b = crate::engine::pdfium()?.bindings();
        let doc = unsafe { b.FPDF_LoadMemDocument(&bytes, None) };
        if doc.is_null() {
            return Err(Error::Engine(
                "PDFium could not reopen the document for form editing".into(),
            ));
        }
        // SAFETY: every field of FPDF_FORMFILLINFO is an integer, a raw
        // pointer or an optional function pointer, for which zero is valid
        // (no callbacks).
        let mut info: Box<FPDF_FORMFILLINFO> = Box::new(unsafe { std::mem::zeroed() });
        info.version = 2;
        let form = unsafe { b.FPDFDOC_InitFormFillEnvironment(doc, &mut *info) };
        if form.is_null() {
            unsafe { b.FPDF_CloseDocument(doc) };
            return Err(Error::Engine(
                "PDFium could not start its form environment".into(),
            ));
        }
        Ok(Self {
            b,
            doc,
            form,
            _bytes: bytes,
            _info: info,
        })
    }

    fn page_count(&self) -> usize {
        unsafe { self.b.FPDF_GetPageCount(self.doc) }.max(0) as usize
    }

    fn page(&self, index: usize) -> Result<RawPage<'_>> {
        let page = unsafe { self.b.FPDF_LoadPage(self.doc, index as c_int) };
        if page.is_null() {
            return Err(Error::NoSuchPage {
                page: index + 1,
                count: self.page_count(),
            });
        }
        unsafe { self.b.FORM_OnAfterLoadPage(page, self.form) };
        Ok(RawPage { raw: self, page })
    }

    /// Call `f` with each widget in page order. `f` may change the document
    /// through [`Raw::apply`].
    fn for_each_widget(&self, f: impl FnMut(&Raw, &Widget) -> Result<()>) -> Result<()> {
        self.for_each_widget_in(0..self.page_count(), f)
    }

    /// Like [`Raw::for_each_widget`], for the given pages only.
    fn for_each_widget_in(
        &self,
        pages: std::ops::Range<usize>,
        mut f: impl FnMut(&Raw, &Widget) -> Result<()>,
    ) -> Result<()> {
        for p in pages {
            let page = self.page(p)?;
            let count = unsafe { self.b.FPDFPage_GetAnnotCount(page.page) };
            for i in 0..count {
                let annot = unsafe { self.b.FPDFPage_GetAnnot(page.page, i) };
                if annot.is_null() {
                    continue;
                }
                let widget = self.read_widget(p, i, annot);
                unsafe { self.b.FPDFPage_CloseAnnot(annot) };
                if let Some(w) = widget {
                    f(self, &w)?;
                }
            }
        }
        Ok(())
    }

    fn read_widget(&self, page: usize, index: c_int, annot: FPDF_ANNOTATION) -> Option<Widget> {
        let b = self.b;
        let form = self.form;
        if unsafe { b.FPDFAnnot_GetSubtype(annot) } != WIDGET {
            return None;
        }
        let kind = match unsafe { b.FPDFAnnot_GetFormFieldType(form, annot) } {
            1 => FieldKind::PushButton,
            2 => FieldKind::Checkbox,
            3 => FieldKind::Radio,
            4 => FieldKind::ComboBox,
            5 => FieldKind::ListBox,
            6 => FieldKind::Text,
            7 => FieldKind::Signature,
            _ => return None, // XFA and unknown widgets
        };
        let name = wide(|buf, len| unsafe { b.FPDFAnnot_GetFormFieldName(form, annot, buf, len) })
            .unwrap_or_default();
        let flags = unsafe { b.FPDFAnnot_GetFormFieldFlags(form, annot) };
        let value =
            wide(|buf, len| unsafe { b.FPDFAnnot_GetFormFieldValue(form, annot, buf, len) });
        let mut rect = FS_RECTF {
            left: 0.0,
            top: 0.0,
            right: 0.0,
            bottom: 0.0,
        };
        unsafe { b.FPDFAnnot_GetRect(annot, &mut rect) };
        let (mut export, mut checked, mut options) = (None, false, Vec::new());
        match kind {
            FieldKind::Checkbox | FieldKind::Radio => {
                export = wide(|buf, len| unsafe {
                    b.FPDFAnnot_GetFormFieldExportValue(form, annot, buf, len)
                });
                checked = b.is_true(unsafe { b.FPDFAnnot_IsChecked(form, annot) });
            }
            FieldKind::ComboBox | FieldKind::ListBox => {
                let n = unsafe { b.FPDFAnnot_GetOptionCount(form, annot) };
                for o in 0..n.max(0) {
                    let label = wide(|buf, len| unsafe {
                        b.FPDFAnnot_GetOptionLabel(form, annot, o, buf, len)
                    })
                    .unwrap_or_default();
                    let sel = b.is_true(unsafe { b.FPDFAnnot_IsOptionSelected(form, annot, o) });
                    options.push((label, sel));
                }
            }
            _ => {}
        }
        Some(Widget {
            page,
            annot: index,
            name,
            kind,
            value,
            export,
            checked,
            options,
            read_only: flags & FLAG_READ_ONLY != 0,
            editable_combo: kind == FieldKind::ComboBox && flags & FLAG_COMBO_EDIT != 0,
            multiline: kind == FieldKind::Text && flags & FLAG_MULTILINE != 0,
            rect: Rect {
                left: rect.left,
                bottom: rect.bottom,
                right: rect.right,
                top: rect.top,
            },
        })
    }

    /// Store `value` in the widget through PDFium's form-fill events.
    /// Returns `true` when the widget is a radio button that matched the
    /// requested export value.
    fn apply(&self, w: &Widget, value: &FieldValue) -> Result<bool> {
        let bad = |why: &str| Error::BadFieldValue {
            field: w.name.clone(),
            reason: why.to_string(),
        };
        if w.read_only {
            return Err(Error::FieldReadOnly(w.name.clone()));
        }
        let b = self.b;
        let page = self.page(w.page)?;
        let annot = unsafe { b.FPDFPage_GetAnnot(page.page, w.annot) };
        if annot.is_null() {
            return Err(bad("the field's widget disappeared"));
        }
        let result = (|| -> Result<bool> {
            match (w.kind, value) {
                (FieldKind::Text, FieldValue::Text(t) | FieldValue::Choice(t)) => {
                    self.type_text(&page, annot, t);
                    Ok(false)
                }
                (FieldKind::Checkbox, v) => {
                    let want = match v {
                        FieldValue::Checked(c) => *c,
                        FieldValue::Text(t) | FieldValue::Choice(t) => parse_bool(t)
                            .ok_or_else(|| bad("expected yes/no, true/false, on/off or 1/0"))?,
                    };
                    if want != w.checked {
                        self.click(&page, w);
                    }
                    Ok(false)
                }
                (FieldKind::Radio, FieldValue::Text(t) | FieldValue::Choice(t)) => {
                    // Clicking a selected radio button leaves it selected, and
                    // the click that selects one button deselects the others.
                    let exp = w.export.as_deref().unwrap_or_default();
                    if !exp.eq_ignore_ascii_case(t) {
                        return Ok(false);
                    }
                    if !w.checked {
                        self.click(&page, w);
                    }
                    Ok(true)
                }
                (FieldKind::Radio, FieldValue::Checked(_)) => {
                    Err(bad("select a radio button by its export value"))
                }
                (
                    FieldKind::ComboBox | FieldKind::ListBox,
                    FieldValue::Text(t) | FieldValue::Choice(t),
                ) => {
                    let index = w.options.iter().position(|(l, _)| l == t).or_else(|| {
                        w.options
                            .iter()
                            .position(|(l, _)| l.eq_ignore_ascii_case(t))
                    });
                    match index {
                        Some(i) => {
                            unsafe { b.FORM_SetFocusedAnnot(self.form, annot) };
                            for (o, (_, sel)) in w.options.iter().enumerate() {
                                if *sel && o != i {
                                    unsafe {
                                        b.FORM_SetIndexSelected(self.form, page.page, o as c_int, 0)
                                    };
                                }
                            }
                            unsafe {
                                b.FORM_SetIndexSelected(self.form, page.page, i as c_int, 1);
                                b.FORM_ForceToKillFocus(self.form);
                            }
                            Ok(false)
                        }
                        None if w.editable_combo => {
                            self.type_text(&page, annot, t);
                            Ok(false)
                        }
                        None => Err(bad(&format!(
                            "no option {t:?}; options are {}",
                            w.options
                                .iter()
                                .map(|(l, _)| l.as_str())
                                .collect::<Vec<_>>()
                                .join(", ")
                        ))),
                    }
                }
                (FieldKind::Signature, _) => Err(bad("signature fields cannot be filled")),
                (FieldKind::PushButton, _) => Err(bad("push buttons hold no value")),
                (_, FieldValue::Checked(_)) => {
                    Err(bad("only checkboxes take a checked/unchecked value"))
                }
            }
        })();
        unsafe { b.FPDFPage_CloseAnnot(annot) };
        result
    }

    /// Replace the whole text of the text widget, then leave it so PDFium
    /// commits the value and rebuilds the appearance.
    fn type_text(&self, page: &RawPage, annot: FPDF_ANNOTATION, text: &str) {
        let b = self.b;
        let mut utf16: Vec<u16> = text.encode_utf16().collect();
        utf16.push(0);
        unsafe {
            b.FORM_SetFocusedAnnot(self.form, annot);
            b.FORM_SelectAllText(self.form, page.page);
            b.FORM_ReplaceSelection(self.form, page.page, utf16.as_ptr());
            b.FORM_ForceToKillFocus(self.form);
        }
    }

    fn click(&self, page: &RawPage, w: &Widget) {
        let x = ((w.rect.left + w.rect.right) / 2.0) as f64;
        let y = ((w.rect.bottom + w.rect.top) / 2.0) as f64;
        unsafe {
            self.b.FORM_OnLButtonDown(self.form, page.page, 0, x, y);
            self.b.FORM_OnLButtonUp(self.form, page.page, 0, x, y);
            self.b.FORM_ForceToKillFocus(self.form);
        }
    }

    fn flatten_all(&self) -> Result<()> {
        for p in 0..self.page_count() {
            let page = self.page(p)?;
            // 0 = FLAT_NORMALDISPLAY: bake in what is shown on screen.
            let r = unsafe { self.b.FPDFPage_Flatten(page.page, 0) };
            if r == 0 {
                return Err(Error::Engine(format!(
                    "PDFium could not flatten page {}",
                    p + 1
                )));
            }
            unsafe { self.b.FPDFPage_GenerateContent(page.page) };
        }
        Ok(())
    }

    /// The document as PDF bytes.
    fn save(&self) -> Result<Vec<u8>> {
        #[repr(C)]
        struct Writer {
            base: FPDF_FILEWRITE,
            out: Vec<u8>,
        }
        unsafe extern "C" fn write_block(
            this: *mut FPDF_FILEWRITE,
            data: *const c_void,
            size: c_ulong,
        ) -> c_int {
            // SAFETY: `this` is the `base` field at offset 0 of a `Writer`.
            let writer = &mut *(this as *mut Writer);
            writer
                .out
                .extend_from_slice(std::slice::from_raw_parts(data as *const u8, size as usize));
            1
        }
        let mut w = Writer {
            base: FPDF_FILEWRITE {
                version: 1,
                WriteBlock: Some(write_block),
            },
            out: Vec::new(),
        };
        let ok = unsafe { self.b.FPDF_SaveAsCopy(self.doc, &mut w.base, 0) };
        if !self.b.is_true(ok) {
            return Err(Error::Engine("PDFium could not save the form".into()));
        }
        Ok(w.out)
    }
}

fn parse_bool(s: &str) -> Option<bool> {
    match s.trim().to_ascii_lowercase().as_str() {
        "true" | "yes" | "on" | "1" | "checked" | "x" => Some(true),
        "false" | "no" | "off" | "0" | "unchecked" | "" => Some(false),
        _ => None,
    }
}

/// Read a UTF-16 string from a PDFium "length in bytes, then fill" getter.
fn wide(get: impl Fn(*mut u16, c_ulong) -> c_ulong) -> Option<String> {
    let bytes = get(std::ptr::null_mut(), 0) as usize;
    if bytes <= 2 {
        return None;
    }
    let mut buf = vec![0u16; bytes.div_ceil(2)];
    get(buf.as_mut_ptr(), bytes as c_ulong);
    while buf.last() == Some(&0) {
        buf.pop();
    }
    Some(String::from_utf16_lossy(&buf))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::testing::form_pdf_bytes;

    fn form() -> Document {
        Document::from_bytes(form_pdf_bytes(), None).unwrap()
    }

    fn reopen(doc: &Document) -> Document {
        Document::from_bytes(doc.to_bytes().unwrap(), None).unwrap()
    }

    fn field(doc: &Document, name: &str) -> FormField {
        doc.form_fields()
            .unwrap()
            .into_iter()
            .find(|f| f.name == name)
            .unwrap_or_else(|| panic!("no field {name}"))
    }

    #[test]
    fn lists_every_field_with_kind_page_options_and_rect() {
        let fields = form().form_fields().unwrap();
        let summary: Vec<_> = fields
            .iter()
            .map(|f| (f.name.as_str(), f.kind, f.page))
            .collect();
        assert_eq!(
            summary,
            [
                ("name", FieldKind::Text, 0),
                ("agree", FieldKind::Checkbox, 0),
                ("country", FieldKind::ComboBox, 0),
                ("size", FieldKind::Radio, 0),
                ("ro", FieldKind::Text, 0),
                ("color", FieldKind::ListBox, 1),
                ("sig", FieldKind::Signature, 1),
                ("go", FieldKind::PushButton, 1),
            ]
        );
        let name = &fields[0];
        assert_eq!(name.value.as_deref(), Some("Ada"));
        assert_eq!(
            name.rect,
            Rect {
                left: 72.0,
                bottom: 700.0,
                right: 272.0,
                top: 720.0
            }
        );
        assert_eq!(fields[2].options, ["Canada", "France", "Japan"]);
        assert_eq!(fields[3].options, ["small", "large"]);
        assert_eq!(fields[3].value, None);
        assert!(fields[4].read_only && !fields[0].read_only);
    }

    #[test]
    fn widgets_list_each_radio_button_and_clicking_one_selects_it() {
        let mut doc = form();
        let widgets = doc.form_widgets().unwrap();
        let radios: Vec<_> = widgets
            .iter()
            .filter(|w| w.kind == FieldKind::Radio)
            .collect();
        assert_eq!(radios.len(), 2);
        assert_eq!(radios[1].export.as_deref(), Some("large"));
        assert!(radios.iter().all(|w| !w.checked));
        assert!(
            radios[0].rect.left != radios[1].rect.left
                || radios[0].rect.bottom != radios[1].rect.bottom
        );
        let agree = widgets.iter().find(|w| w.name == "agree").unwrap();
        assert!(!agree.checked && agree.rect.width() > 0.0);
        doc.set_field("size", FieldValue::Choice("large".into()))
            .unwrap();
        doc.set_field("agree", FieldValue::Checked(true)).unwrap();
        assert_eq!(doc.form_widgets_on(1).unwrap().len(), 3);
        assert!(doc.form_widgets_on(9).unwrap().is_empty());
        let after = doc.form_widgets().unwrap();
        let on: Vec<_> = after
            .iter()
            .filter(|w| w.kind == FieldKind::Radio && w.checked)
            .map(|w| w.export.clone().unwrap())
            .collect();
        assert_eq!(on, ["large"]);
        assert!(after.iter().find(|w| w.name == "agree").unwrap().checked);
    }

    #[test]
    fn values_persist_after_save_and_reopen() {
        let mut doc = form();
        doc.set_fields(&[
            ("name", FieldValue::Text("Grace Hopper".into())),
            ("agree", FieldValue::Checked(true)),
            ("country", FieldValue::Choice("France".into())),
            ("size", FieldValue::Choice("large".into())),
            ("color", FieldValue::Choice("blue".into())),
        ])
        .unwrap();
        let doc = reopen(&doc);
        assert_eq!(field(&doc, "name").value.as_deref(), Some("Grace Hopper"));
        assert_eq!(field(&doc, "agree").value.as_deref(), Some("Yes"));
        assert_eq!(field(&doc, "country").value.as_deref(), Some("France"));
        assert_eq!(field(&doc, "size").value.as_deref(), Some("large"));
        assert_eq!(field(&doc, "color").value.as_deref(), Some("Blue"));
    }

    #[test]
    fn a_checkbox_can_be_cleared_and_a_radio_changed() {
        let mut doc = form();
        doc.set_field("agree", FieldValue::Text("yes".into()))
            .unwrap();
        doc.set_field("agree", FieldValue::Checked(false)).unwrap();
        doc.set_field("size", FieldValue::Choice("small".into()))
            .unwrap();
        doc.set_field("size", FieldValue::Choice("large".into()))
            .unwrap();
        assert_eq!(field(&doc, "agree").value, None);
        assert_eq!(field(&doc, "size").value.as_deref(), Some("large"));
    }

    #[test]
    fn filled_text_is_drawn_on_the_page() {
        let blank = form().render(0, 1.0).unwrap();
        let mut doc = form();
        doc.set_field("name", FieldValue::Text("WWWWWWWWWW".into()))
            .unwrap();
        // The saved field carries an appearance stream, so viewers that do
        // not rebuild appearances show the text too.
        let bytes = doc.to_bytes().unwrap();
        let text = String::from_utf8_lossy(&bytes);
        let obj = text.lines().find(|l| l.contains("/T(name)")).unwrap();
        assert!(obj.contains("/AP<</N "), "{obj}");
        let filled = reopen(&doc).render(0, 1.0).unwrap();
        // The name field is at y 700-720 of 792 points: pixel rows 72..92.
        let ink = |img: &image::RgbaImage| {
            (72..92)
                .flat_map(|y| (72..272).map(move |x| (x, y)))
                .filter(|&(x, y)| img.get_pixel(x, y).0[0] < 128)
                .count()
        };
        assert!(
            ink(&filled) > ink(&blank) + 50,
            "{} vs {}",
            ink(&filled),
            ink(&blank)
        );
    }

    #[test]
    fn bad_requests_are_refused_and_change_nothing() {
        let mut doc = form();
        let before = doc.form_fields().unwrap();
        let err = |r: Result<()>| r.unwrap_err();
        assert!(matches!(
            err(doc.set_field("nope", FieldValue::Text("x".into()))),
            Error::NoSuchField(_)
        ));
        assert!(matches!(
            err(doc.set_field("ro", FieldValue::Text("x".into()))),
            Error::FieldReadOnly(_)
        ));
        assert!(matches!(
            err(doc.set_field("country", FieldValue::Choice("Mars".into()))),
            Error::BadFieldValue { .. }
        ));
        assert!(matches!(
            err(doc.set_field("size", FieldValue::Choice("huge".into()))),
            Error::BadFieldValue { .. }
        ));
        assert!(matches!(
            err(doc.set_field("sig", FieldValue::Text("x".into()))),
            Error::BadFieldValue { .. }
        ));
        assert!(matches!(
            err(doc.set_field("agree", FieldValue::Text("maybe".into()))),
            Error::BadFieldValue { .. }
        ));
        assert_eq!(doc.form_fields().unwrap(), before);
    }

    #[test]
    fn flatten_removes_the_fields_and_keeps_the_look() {
        let mut doc = form();
        doc.set_field("name", FieldValue::Text("WWWWWWWWWW".into()))
            .unwrap();
        doc.set_field("agree", FieldValue::Checked(true)).unwrap();
        let before = doc.render(0, 1.0).unwrap();
        doc.flatten_forms().unwrap();
        let doc = reopen(&doc);
        assert!(doc.form_fields().unwrap().is_empty());
        let after = doc.render(0, 1.0).unwrap();
        let dark = |img: &image::RgbaImage| img.pixels().filter(|p| p.0[0] < 128).count();
        let (b, a) = (dark(&before), dark(&after));
        assert!(b > 0 && a.abs_diff(b) * 10 < b, "before {b}, after {a}");
    }

    #[test]
    fn a_document_without_a_form_has_no_fields() {
        let doc = crate::document::testing::numbered_pdf(1);
        assert!(doc.form_fields().unwrap().is_empty());
    }
}
