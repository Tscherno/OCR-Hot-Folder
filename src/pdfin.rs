//! Reading PDFs: the pictures of the pages, the text they already contain, and whether a
//! page was made on a computer or is a scan.

use crate::tr;
use hayro::hayro_syntax::LoadPdfError;
use image::RgbImage;
use lopdf::{Dictionary, Document, Object, ObjectId};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

/// Largest page picture (an A2 sheet at 300 dpi). Bigger sheets get a lower resolution, one
/// of them could otherwise take all the memory.
const MAX_PIXELS: f32 = 36e6;

/// What a page of a PDF brings along.
enum Own {
    /// Made on a computer, with its text.
    Text(String),
    /// Hardly any text and no large picture: an empty page, a chapter title, a drawing.
    Little(String),
    /// A scan, whether or not it carries the text of another recognition program, or text
    /// that makes no sense.
    Scan,
}

/// An opened PDF whose pages are rendered one at a time.
pub struct PdfFile {
    pdf: hayro::hayro_syntax::Pdf,
    /// Empty if the text of the file is not wanted.
    own: Vec<Own>,
    /// Pages scanned in black and white (see `ink`).
    ink: Vec<bool>,
}

impl PdfFile {
    /// `want_text`: look for text the pages already have.
    pub fn open(path: &Path, want_text: bool) -> Result<PdfFile, String> {
        let data = std::fs::read(path).map_err(|e| e.to_string())?;
        // The rest of a cut-off file can often be opened, as blank or half-empty pages.
        if !data[data.len().saturating_sub(4096)..].windows(5).any(|w| w == b"%%EOF") {
            return Err(tr!("the PDF is incomplete, its end is missing", "das PDF ist unvollständig, das Ende fehlt"));
        }
        let (own, ink) = Document::load_mem(&data)
            .map(|d| (if want_text { own_texts(&d) } else { vec![] }, d.get_pages().values().map(|id| is_ink(&d, *id)).collect()))
            .unwrap_or_default();
        let pdf = hayro::hayro_syntax::Pdf::new(data)
            .map_err(|e| match e {
                LoadPdfError::Decryption(_) => tr!("the PDF is protected by a password", "das PDF ist mit einem Kennwort geschützt"),
                LoadPdfError::Invalid => tr!("the PDF is damaged", "das PDF ist beschädigt"),
            })?;
        Ok(PdfFile { pdf, own, ink })
    }

    pub fn len(&self) -> usize {
        self.pdf.pages().len()
    }

    /// Whether a page is a scan stored in nothing but black and white. In doubt it is not.
    pub fn ink(&self, page: usize) -> bool {
        self.ink.len() == self.len() && self.ink[page]
    }

    /// The text of a page that was made on a computer.
    pub fn text(&self, page: usize) -> Option<&str> {
        match self.own.get(page)? {
            Own::Text(t) => Some(t),
            _ => None,
        }
    }

    /// The texts of all pages if the file was made on a computer: there is nothing to
    /// recognise or to clean. Single pages may be empty or hold a drawing only.
    pub fn digital(&self) -> Option<Vec<&str>> {
        if self.own.len() != self.len() || !self.own.iter().any(|o| matches!(o, Own::Text(_))) {
            return None;
        }
        self.own.iter().map(|o| match o {
            Own::Text(t) | Own::Little(t) => Some(t.as_str()),
            Own::Scan => None,
        }).collect()
    }

    /// Render the pages in order: `f` gets each one with its resolution and returns false
    /// to stop. A scan with a picture that cannot be read is an error, it would become a
    /// blank page.
    pub fn each_page(&self, dpi: f32, mut f: impl FnMut(usize, RgbImage, f32) -> bool) -> Result<(), String> {
        use hayro::hayro_interpret::InterpreterWarning;
        use hayro::hayro_interpret::InterpreterSettings;
        use hayro::vello_cpu::color::palette::css::WHITE;
        use hayro::{render, PixmapSettings, RenderCache, RenderSettings};
        let cache = RenderCache::new();
        let broken = Arc::new(AtomicBool::new(false));
        let mark = broken.clone();
        let interpreter = InterpreterSettings {
            warning_sink: Arc::new(move |w| {
                if matches!(w, InterpreterWarning::ImageDecodeFailure) {
                    mark.store(true, Ordering::Relaxed);
                }
            }),
            ..Default::default()
        };
        for (i, page) in self.pdf.pages().iter().enumerate() {
            let (w, h) = page.render_dimensions();
            let inches = (w / 72.0 * h / 72.0).max(0.01);
            let dpi = dpi.min((MAX_PIXELS / inches).sqrt());
            let settings = PixmapSettings { x_scale: dpi / 72.0, y_scale: dpi / 72.0, bg_color: WHITE };
            let img = {
                let pix = render(page, &cache, &interpreter, &RenderSettings::default(), &settings);
                let mut img = RgbImage::new(pix.width() as u32, pix.height() as u32);
                for (p, s) in img.pixels_mut().zip(pix.data_as_u8_slice().chunks_exact(4)) {
                    p.0 = [s[0], s[1], s[2]];
                }
                img
            };
            if broken.swap(false, Ordering::Relaxed) && self.text(i).is_none() {
                let n = i + 1;
                return Err(tr!("a picture on page {n} cannot be read", "ein Bild auf Seite {n} kann nicht gelesen werden"));
            }
            if !f(i, img, dpi) {
                break;
            }
        }
        Ok(())
    }
}

fn own_texts(doc: &Document) -> Vec<Own> {
    doc.get_pages()
        .iter()
        .map(|(n, id)| {
            if is_scan(doc, *id) {
                return Own::Scan;
            }
            match doc.extract_text(&[*n]) {
                Ok(t) if crate::quality::plausible_text(&t) => Own::Text(t),
                Ok(t) if t.chars().filter(|c| !c.is_whitespace()).count() < 20 => Own::Little(t),
                _ => Own::Scan,
            }
        })
        .collect()
}

/// A page that mostly consists of pictures, or whose text is invisible (the layer a
/// recognition program puts over a scan).
fn is_scan(doc: &Document, page: ObjectId) -> bool {
    let look = look_at(doc, page);
    look.pictures > 0.5 * page_area(doc, page) || look.hidden > look.visible
}

/// A scan of one bit per pixel, without anything on it that has shades.
fn is_ink(doc: &Document, page: ObjectId) -> bool {
    let look = look_at(doc, page);
    !look.shades && look.pictures > 0.5 * page_area(doc, page) && !has_notes(doc, page)
}

/// Stamps, signatures and the like that are drawn over the page, in whatever shade.
fn has_notes(doc: &Document, page: ObjectId) -> bool {
    let Ok(page) = doc.get_dictionary(page) else { return true };
    if !page.has(b"Annots") {
        return false;
    }
    // Links and other notes without a picture of their own are not drawn.
    !page.get_deref(b"Annots", doc).and_then(|a| a.as_array()).is_ok_and(|notes| {
        notes.iter().all(|n| doc.dereference(n).ok().and_then(|(_, n)| n.as_dict().ok()).is_some_and(|n| !n.has(b"AP")))
    })
}

fn look_at(doc: &Document, page: ObjectId) -> Look<'_> {
    let mut look = Look { doc, pictures: 0.0, visible: 0, hidden: 0, shades: false };
    let resources = match doc.get_page_resources(page) {
        Ok((own, ids)) => own.into_iter().chain(ids.iter().filter_map(|id| doc.get_dictionary(*id).ok())).collect(),
        Err(_) => vec![],
    };
    look.content(&doc.get_page_content(page), &resources, State::default(), 0);
    look
}

fn page_area(doc: &Document, page: ObjectId) -> f32 {
    let mut node = doc.get_dictionary(page).ok();
    for _ in 0..32 {
        let Some(d) = node else { break };
        if let Some([x0, y0, x1, y1]) = d.get_deref(b"MediaBox", doc).ok().and_then(numbers) {
            return ((x1 - x0) * (y1 - y0)).abs();
        }
        node = d.get_deref(b"Parent", doc).ok().and_then(|p| p.as_dict().ok());
    }
    595.0 * 842.0
}

fn numbers<const N: usize>(o: &Object) -> Option<[f32; N]> {
    let v: Vec<f32> = o.as_array().ok()?.iter().filter_map(|x| x.as_float().ok()).collect();
    v.try_into().ok()
}

#[derive(Clone, Copy)]
struct State {
    /// Maps the unit square of a picture to the page.
    matrix: [f32; 6],
    /// Text rendering mode 3: neither filled nor outlined.
    hidden: bool,
}

impl Default for State {
    fn default() -> Self {
        State { matrix: [1.0, 0.0, 0.0, 1.0, 0.0, 0.0], hidden: false }
    }
}

impl State {
    fn transform(&mut self, m: [f32; 6]) {
        let n = self.matrix;
        self.matrix = [
            m[0] * n[0] + m[1] * n[2],
            m[0] * n[1] + m[1] * n[3],
            m[2] * n[0] + m[3] * n[2],
            m[2] * n[1] + m[3] * n[3],
            m[4] * n[0] + m[5] * n[2] + n[4],
            m[4] * n[1] + m[5] * n[3] + n[5],
        ];
    }

    fn unit_area(&self) -> f32 {
        let [a, b, c, d, ..] = self.matrix;
        (a * d - b * c).abs()
    }
}

struct Look<'a> {
    doc: &'a Document,
    /// Area covered by pictures (in points²), overlaps counted twice.
    pictures: f32,
    visible: usize,
    hidden: usize,
    /// Something is or may be neither black nor white. Colours show in the picture itself.
    shades: bool,
}

impl<'a> Look<'a> {
    fn content(&mut self, data: &[u8], resources: &Vec<&'a Dictionary>, mut state: State, depth: usize) {
        let Ok(content) = lopdf::content::Content::decode(data) else { return };
        let mut saved = Vec::new();
        for op in content.operations {
            match op.operator.as_str() {
                "q" => saved.push(state),
                "Q" => state = saved.pop().unwrap_or(state),
                "cm" => {
                    if let Some(m) = numbers(&Object::Array(op.operands)) {
                        state.transform(m);
                    }
                }
                "Tr" => state.hidden = op.operands.first().and_then(|o| o.as_i64().ok()) == Some(3),
                "Tj" | "TJ" | "'" | "\"" => {
                    let n: usize = op.operands.iter().map(text_length).sum();
                    *(if state.hidden { &mut self.hidden } else { &mut self.visible }) += n;
                }
                "BI" => {
                    self.pictures += state.unit_area();
                    self.shades = true;
                }
                "sh" => self.shades = true,
                "gs" => {
                    let set = op.operands.first().and_then(|o| o.as_name().ok()).and_then(|name| {
                        resources.iter().find_map(|r| r.get_deref(b"ExtGState", self.doc).ok()?.as_dict().ok()?.get_deref(name, self.doc).ok()?.as_dict().ok())
                    });
                    self.shades |= set.is_none_or(|s| see_through(self.doc, s));
                }
                "g" | "rg" | "k" | "sc" | "scn" | "G" | "RG" | "K" | "SC" | "SCN" => {
                    self.shades |= !op.operands.iter().all(|o| o.as_float().is_ok_and(|v| v == 0.0 || v == 1.0));
                }
                "Do" => {
                    let object = op.operands.first().and_then(|o| o.as_name().ok()).and_then(|name| {
                        resources.iter().find_map(|r| {
                            r.get_deref(b"XObject", self.doc).ok()?.as_dict().ok()?.get_deref(name, self.doc).ok()?.as_stream().ok()
                        })
                    });
                    let Some(stream) = object else { continue };
                    match stream.dict.get(b"Subtype").and_then(|s| s.as_name()) {
                        Ok(b"Image") => {
                            self.pictures += state.unit_area();
                            self.shades |= !one_bit(self.doc, &stream.dict);
                        }
                        Ok(b"Form") if depth < 6 => {
                            let mut inner = state;
                            if let Some(m) = stream.dict.get_deref(b"Matrix", self.doc).ok().and_then(numbers) {
                                inner.transform(m);
                            }
                            let own = stream.dict.get_deref(b"Resources", self.doc).ok().and_then(|r| r.as_dict().ok());
                            let res = own.map_or_else(|| resources.clone(), |r| vec![r]);
                            let data = stream.decompressed_content().unwrap_or_else(|_| stream.content.clone());
                            self.content(&data, &res, inner, depth + 1);
                        }
                        _ => {}
                    }
                }
                _ => {}
            }
        }
    }
}

/// Whether a graphics state makes black print grey.
fn see_through(doc: &Document, state: &Dictionary) -> bool {
    let is = |key: &[u8], fine: &dyn Fn(&Object) -> bool| state.get_deref(key, doc).map_or(!state.has(key), fine);
    let solid = |o: &Object| o.as_float().is_ok_and(|v| v == 1.0);
    let named = |o: &Object| matches!(o.as_name(), Ok(b"None" | b"Normal" | b"Compatible"));
    !(is(b"ca", &solid) && is(b"CA", &solid) && is(b"SMask", &named) && is(b"BM", &named))
}

/// A picture of black and white, or a mask through which the colour of the page is painted.
fn one_bit(doc: &Document, picture: &Dictionary) -> bool {
    // A plain mask only cuts holes.
    if picture.has(b"SMask") {
        return false;
    }
    if picture.get_deref(b"ImageMask", doc).is_ok_and(|m| matches!(m.as_bool(), Ok(true))) {
        return true;
    }
    let gray = |o: &Object| matches!(o.as_name(), Ok(b"DeviceGray" | b"G"));
    let space = picture.get_deref(b"ColorSpace", doc);
    picture.get_deref(b"BitsPerComponent", doc).ok().and_then(|b| b.as_i64().ok()) == Some(1)
        && space.is_ok_and(|s| {
            gray(s) || s.as_array().is_ok_and(|a| {
                let part = |i: usize| a.get(i).and_then(|o| doc.dereference(o).ok()).map(|(_, o)| o);
                match part(0).and_then(|o| o.as_name().ok()) {
                    Some(b"CalGray") => true,
                    Some(b"ICCBased") => part(1).and_then(|o| o.as_stream().ok()).and_then(|s| s.dict.get_deref(b"N", doc).ok()).and_then(|n| n.as_i64().ok()) == Some(1),
                    // Two colours, which have to be black and white.
                    Some(b"Indexed") => match part(3) {
                        Some(Object::String(t, _)) => t.iter().all(|v| matches!(v, 0 | 255)),
                        Some(Object::Stream(t)) => t.decompressed_content().unwrap_or_else(|_| t.content.clone()).iter().all(|v| matches!(v, 0 | 255)),
                        _ => false,
                    },
                    _ => false,
                }
            })
        })
}

fn text_length(o: &Object) -> usize {
    match o {
        Object::String(s, _) => s.len(),
        Object::Array(a) => a.iter().map(text_length).sum(),
        _ => 0,
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use pdf_writer::{Content, Finish, Name, Pdf, Rect, Ref, Str};

    /// A page of text on A4 with a picture `size` points wide and high; `hidden` text is the
    /// layer of a scan.
    pub fn sample_pdf(size: f32, hidden: bool) -> Vec<u8> {
        let mut pdf = Pdf::new();
        let id = Ref::new;
        pdf.catalog(id(1)).pages(id(2));
        pdf.pages(id(2)).kids([id(3)]).count(1);
        let mut page = pdf.page(id(3));
        page.media_box(Rect::new(0.0, 0.0, 595.0, 842.0)).parent(id(2)).contents(id(4));
        let mut res = page.resources();
        res.fonts().pair(Name(b"F1"), id(5));
        res.x_objects().pair(Name(b"Im1"), id(6));
        res.finish();
        page.finish();
        pdf.type1_font(id(5)).base_font(Name(b"Helvetica"));
        let mut x = pdf.image_xobject(id(6), &[90, 120, 200]);
        x.width(1).height(1).bits_per_component(8).color_space().device_rgb();
        x.finish();
        let mut c = Content::new();
        c.save_state();
        c.transform([size, 0.0, 0.0, size.min(842.0), 0.0, 0.0]);
        c.x_object(Name(b"Im1"));
        c.restore_state();
        c.begin_text().set_font(Name(b"F1"), 12.0);
        if hidden {
            c.set_text_rendering_mode(pdf_writer::types::TextRenderingMode::Invisible);
        }
        c.next_line(60.0, 780.0);
        for i in 0..20 {
            c.show(Str(format!("Invoice line {i} for the order of ten blue chairs and one table").as_bytes()));
            c.next_line(0.0, -18.0);
        }
        c.end_text();
        pdf.stream(id(4), &c.finish());
        pdf.finish()
    }

    fn open(name: &str, data: &[u8]) -> PdfFile {
        let p = std::env::temp_dir().join(format!("ocr-hotfolder-test-pdfin-{name}-{}.pdf", std::process::id()));
        std::fs::write(&p, data).unwrap();
        let f = PdfFile::open(&p, true).unwrap();
        let _ = std::fs::remove_file(p);
        f
    }

    /// A scan of one bit per pixel, with `more` in the page and `space` for its colours.
    fn one_bit_scan(more: &str, space: Object, bits: i64) -> bool {
        let mut doc = Document::load_mem(&sample_pdf(1000.0, true)).unwrap();
        for o in doc.objects.values_mut() {
            let Object::Stream(s) = o else { continue };
            if s.dict.has(b"BitsPerComponent") {
                s.dict.set("BitsPerComponent", bits);
                s.dict.set("ColorSpace", space.clone());
                s.set_content(vec![0; 3]);
            } else {
                let mut c = more.as_bytes().to_vec();
                c.extend(&s.content);
                s.set_content(c);
            }
        }
        let mut data = Vec::new();
        doc.save_to(&mut data).unwrap();
        open(&format!("ink{}-{bits}", more.len()), &data).ink(0)
    }

    #[test]
    fn only_scans_in_black_and_white_count_as_ink() {
        let gray = || Object::from("DeviceGray");
        let palette = |c: &[u8]| Object::Array(vec!["Indexed".into(), "DeviceRGB".into(), 1.into(), Object::string_literal(c)]);
        assert!(one_bit_scan("", gray(), 1));
        assert!(one_bit_scan("0 g 1 1 1 rg ", palette(&[255, 255, 255, 0, 0, 0]), 1));
        assert!(!one_bit_scan("", gray(), 8), "shades of grey");
        assert!(!one_bit_scan("", palette(&[255, 255, 255, 0, 0, 90]), 1), "blue print");
        assert!(!one_bit_scan("0.5 g 0 0 90 90 re f ", gray(), 1), "a grey box on it");
        assert!(!one_bit_scan("/Gone gs ", gray(), 1), "not known");
        let doc = Document::new();
        let state = |key: &str, v: Object| {
            let mut d = Dictionary::new();
            d.set("TK", false);
            d.set(key, v);
            see_through(&doc, &d)
        };
        assert!(!state("ca", 1.into()) && !state("BM", "Normal".into()) && !state("SMask", "None".into()));
        assert!(state("ca", Object::Real(0.5)) && state("BM", "Multiply".into()) && state("SMask", Dictionary::new().into()));
        for (key, ink) in [("AP", false), ("A", true)] {
            let mut doc = Document::load_mem(&sample_pdf(1000.0, true)).unwrap();
            for o in doc.objects.values_mut() {
                if let Object::Stream(s) = o {
                    if s.dict.has(b"BitsPerComponent") {
                        s.dict.set("BitsPerComponent", 1);
                        s.dict.set("ColorSpace", "DeviceGray");
                    }
                }
            }
            let mut note = Dictionary::new();
            note.set(key, Dictionary::new());
            let note = doc.add_object(note);
            let page = doc.get_pages()[&1];
            assert!(is_ink(&doc, page));
            doc.get_dictionary_mut(page).unwrap().set("Annots", vec![note.into()]);
            assert_eq!(is_ink(&doc, page), ink, "{key}");
        }
        assert!(!open("ink-logo", &sample_pdf(120.0, false)).ink(0));
    }

    #[test]
    fn digital_pages_and_scans() {
        let letter = open("logo", &sample_pdf(120.0, false));
        assert!(letter.digital().is_some(), "a letter with a logo");
        assert!(letter.text(0).unwrap().contains("ten blue chairs"));
        assert!(!open("scan", &sample_pdf(1000.0, false)).digital().is_some(), "a page-sized picture");
        assert!(!open("layer", &sample_pdf(120.0, true)).digital().is_some(), "invisible text");
        assert!(!open("both", &sample_pdf(1000.0, true)).digital().is_some());
        // An empty page does not turn the whole file into pictures.
        let mut doc = Document::load_mem(&sample_pdf(120.0, false)).unwrap();
        let first = doc.get_pages()[&1];
        let mut page = doc.get_dictionary(first).unwrap().clone();
        page.remove(b"Contents");
        let parent = page.get(b"Parent").unwrap().as_reference().unwrap();
        let empty = doc.add_object(page);
        let tree = doc.get_dictionary_mut(parent).unwrap();
        tree.set("Kids", vec![first.into(), empty.into()]);
        tree.set("Count", 2);
        let mut data = Vec::new();
        doc.save_to(&mut data).unwrap();
        let two = open("empty-page", &data);
        assert_eq!(two.digital().map(|t| t.len()), Some(2));
        assert!(two.text(1).is_none());
    }

    #[test]
    fn huge_sheets_do_not_eat_the_memory() {
        let mut pdf = Pdf::new();
        let id = Ref::new;
        pdf.catalog(id(1)).pages(id(2));
        pdf.pages(id(2)).kids([id(3)]).count(1);
        pdf.page(id(3)).media_box(Rect::new(0.0, 0.0, 7200.0, 7200.0)).parent(id(2)).contents(id(4));
        pdf.stream(id(4), b"");
        let f = open("huge", &pdf.finish());
        assert!(f.digital().is_none());
        f.each_page(300.0, |_, img, dpi| {
            assert!(img.width() as f32 * img.height() as f32 <= MAX_PIXELS * 1.01);
            assert!((dpi - 60.0).abs() < 1.0, "{dpi}");
            true
        })
        .unwrap();
    }

    /// Both would become blank pages, and the original would be moved away as done.
    #[test]
    fn damaged_scans_are_errors() {
        let (mut pdf, id) = (Pdf::new(), Ref::new);
        pdf.catalog(id(1)).pages(id(2));
        pdf.pages(id(2)).kids([id(3)]).count(1);
        let mut page = pdf.page(id(3));
        page.media_box(Rect::new(0.0, 0.0, 100.0, 100.0)).parent(id(2)).contents(id(4));
        page.resources().x_objects().pair(Name(b"I"), id(5));
        page.finish();
        let mut c = Content::new();
        c.transform([100.0, 0.0, 0.0, 100.0, 0.0, 0.0]).x_object(Name(b"I"));
        pdf.stream(id(4), &c.finish());
        let mut image = pdf.image_xobject(id(5), b"this is not a JPEG");
        image.width(10).height(10).bits_per_component(8);
        image.filter(pdf_writer::Filter::DctDecode);
        image.color_space().device_rgb();
        image.finish();
        let data = pdf.finish();
        assert!(open("broken", &data).each_page(72.0, |_, _, _| true).is_err());

        let path = std::env::temp_dir().join(format!("ocr-pdf-cut-{}.pdf", std::process::id()));
        std::fs::write(&path, &data[..data.len() - 20]).unwrap();
        assert!(PdfFile::open(&path, true).is_err_and(|e| e.contains("incomplete")));
        std::fs::remove_file(path).unwrap();
    }
}
