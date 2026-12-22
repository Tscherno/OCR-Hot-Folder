//! Text, Word and HTML files built from the recognised text of each page.

use std::io::Write;
use std::path::Path;

/// Split recognised text into pages (form feed) and paragraphs (blank lines).
pub fn pages_from_text(text: &str) -> Vec<String> {
    let mut pages: Vec<String> = text.split('\u{c}').map(|s| s.to_string()).collect();
    while pages.len() > 1 && pages.last().map(|p| p.trim().is_empty()).unwrap_or(false) {
        pages.pop();
    }
    pages
}

pub fn paragraphs(page: &str, keep_line_breaks: bool) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur: Vec<String> = Vec::new();
    let flush = |cur: &mut Vec<String>, out: &mut Vec<String>| {
        if cur.is_empty() {
            return;
        }
        if keep_line_breaks {
            out.push(cur.join("\n"));
        } else {
            let mut s = String::new();
            for line in cur.iter() {
                if s.ends_with('-') && line.chars().next().map(|c| c.is_lowercase()).unwrap_or(false) {
                    s.pop();
                    s.push_str(line);
                } else {
                    if !s.is_empty() {
                        s.push(' ');
                    }
                    s.push_str(line);
                }
            }
            out.push(s);
        }
        cur.clear();
    };
    for line in page.lines() {
        let l = line.trim_end();
        if l.trim().is_empty() {
            flush(&mut cur, &mut out);
        } else {
            cur.push(l.trim_start().to_string());
        }
    }
    flush(&mut cur, &mut out);
    out
}

use crate::layout::{BOLD_OFF, BOLD_ON, CELL, TABLE_ROW};

/// What the writers put on a page: paragraphs (with bold marks) and tables.
pub enum Block {
    Para(String),
    Table(Vec<Vec<String>>),
}

/// Split a page into paragraphs and tables (see the marks in layout.rs).
pub fn blocks(page: &str, keep_line_breaks: bool) -> Vec<Block> {
    let mut out = Vec::new();
    let mut text = String::new();
    let mut table: Vec<Vec<String>> = Vec::new();
    let flush_text = |text: &mut String, out: &mut Vec<Block>| {
        for p in paragraphs(text, keep_line_breaks) {
            out.push(Block::Para(p));
        }
        text.clear();
    };
    for line in page.lines() {
        if let Some(row) = line.strip_prefix(TABLE_ROW) {
            if !text.is_empty() {
                flush_text(&mut text, &mut out);
            }
            table.push(row.split(CELL).map(|c| c.trim().to_string()).collect());
        } else {
            if !table.is_empty() {
                out.push(Block::Table(std::mem::take(&mut table)));
            }
            text.push_str(line);
            text.push('\n');
        }
    }
    if !table.is_empty() {
        out.push(Block::Table(table));
    }
    flush_text(&mut text, &mut out);
    out
}

/// Text runs: (text, bold).
pub fn runs(s: &str) -> Vec<(String, bool)> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut bold = false;
    for c in s.chars() {
        if c == BOLD_ON || c == BOLD_OFF {
            if !cur.is_empty() {
                out.push((std::mem::take(&mut cur), bold));
            }
            bold = c == BOLD_ON;
        } else {
            cur.push(c);
        }
    }
    if !cur.is_empty() {
        out.push((cur, bold));
    }
    out
}

fn strip(s: &str) -> String {
    s.replace([BOLD_ON, BOLD_OFF], "")
}

/// Plain text (UTF-8): paragraphs separated by a blank line, pages by a form feed.
pub fn write_txt(path: &Path, text: &str, line_breaks: bool) -> std::io::Result<()> {
    let pages: Vec<String> = pages_from_text(text)
        .iter()
        .map(|page| {
            let blocks: Vec<String> = blocks(page, line_breaks)
                .into_iter()
                .map(|b| match b {
                    Block::Para(p) => strip(&p).replace('\n', "\r\n"),
                    Block::Table(rows) => rows.iter().map(|r| strip(&r.join("\t"))).collect::<Vec<_>>().join("\r\n"),
                })
                .collect();
            blocks.join("\r\n\r\n") + "\r\n"
        })
        .collect();
    std::fs::write(path, pages.join("\u{c}"))
}

/// Escaped for XML and HTML. Control characters, which a PDF's own text may contain, make
/// a Word file unreadable.
fn xml_esc(s: &str) -> String {
    s.chars()
        .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
        .collect::<String>()
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

pub fn write_html(path: &Path, title: &str, text: &str, line_breaks: bool) -> std::io::Result<()> {
    let mut s = format!(
        "<!DOCTYPE html>\n<html><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width\"><title>{}</title>\n<style>\
body{{font:16px/1.5 system-ui,sans-serif;max-width:46em;margin:2em auto;padding:0 1em}}\
section+section{{border-top:1px dashed #aaa;margin-top:2em;padding-top:1em;break-before:page}}\
table{{border-collapse:collapse;margin:1em 0}}td{{border:1px solid #999;padding:.2em .5em;vertical-align:top}}</style></head><body>\n",
        xml_esc(title)
    );
    for page in pages_from_text(text) {
        s.push_str("<section>\n");
        for b in blocks(&page, line_breaks) {
            match b {
                Block::Para(p) => {
                    s.push_str("<p>");
                    for (t, bold) in runs(&p) {
                        let e = xml_esc(&t).replace('\n', "<br>");
                        s.push_str(&if bold { format!("<b>{e}</b>") } else { e });
                    }
                    s.push_str("</p>\n");
                }
                Block::Table(rows) => {
                    s.push_str("<table>\n");
                    for r in &rows {
                        let cells: String = r.iter().map(|c| format!("<td>{}</td>", xml_esc(&strip(c)))).collect();
                        s.push_str(&format!("<tr>{cells}</tr>\n"));
                    }
                    s.push_str("</table>\n");
                }
            }
        }
        s.push_str("</section>\n");
    }
    s.push_str("</body></html>\n");
    std::fs::write(path, s)
}

pub fn write_docx(path: &Path, text: &str, line_breaks: bool) -> std::io::Result<()> {
    const HEAD: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>";
    const W: &str = "xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\"";
    let mut body = String::new();
    for (i, page) in pages_from_text(text).iter().enumerate() {
        if i > 0 {
            body.push_str("<w:p><w:r><w:br w:type=\"page\"/></w:r></w:p>");
        }
        for b in blocks(page, line_breaks) {
            match b {
                Block::Para(p) => {
                    body.push_str("<w:p>");
                    for (t, bold) in runs(&p) {
                        body.push_str(if bold { "<w:r><w:rPr><w:b/></w:rPr>" } else { "<w:r>" });
                        for (n, line) in t.split('\n').enumerate() {
                            if n > 0 {
                                body.push_str("<w:br/>");
                            }
                            for (k, part) in line.split('\t').enumerate() {
                                if k > 0 {
                                    body.push_str("<w:tab/>");
                                }
                                body.push_str(&format!("<w:t xml:space=\"preserve\">{}</w:t>", xml_esc(part)));
                            }
                        }
                        body.push_str("</w:r>");
                    }
                    body.push_str("</w:p>");
                }
                Block::Table(rows) => {
                    let n = rows.iter().map(|r| r.len()).max().unwrap_or(1).max(1);
                    body.push_str("<w:tbl><w:tblPr><w:tblW w:w=\"0\" w:type=\"auto\"/><w:tblBorders>");
                    for side in ["top", "left", "bottom", "right", "insideH", "insideV"] {
                        body.push_str(&format!("<w:{side} w:val=\"single\" w:sz=\"4\" w:space=\"0\" w:color=\"999999\"/>"));
                    }
                    body.push_str("</w:tblBorders></w:tblPr><w:tblGrid>");
                    body.push_str(&format!("<w:gridCol w:w=\"{}\"/>", 9600 / n).repeat(n));
                    body.push_str("</w:tblGrid>");
                    for r in &rows {
                        body.push_str("<w:tr>");
                        for c in 0..n {
                            let v = strip(r.get(c).map(String::as_str).unwrap_or(""));
                            body.push_str(&format!("<w:tc><w:p><w:r><w:t xml:space=\"preserve\">{}</w:t></w:r></w:p></w:tc>", xml_esc(&v)));
                        }
                        body.push_str("</w:tr>");
                    }
                    body.push_str("</w:tbl><w:p/>");
                }
            }
        }
    }
    let types = "http://schemas.openxmlformats.org/package/2006/content-types";
    let part = "application/vnd.openxmlformats-officedocument.wordprocessingml";
    let rels = "http://schemas.openxmlformats.org/package/2006/relationships";
    let rel = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
    let entries = [
        (
            "[Content_Types].xml",
            format!(
                "{HEAD}<Types xmlns=\"{types}\"><Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/>\
<Default Extension=\"xml\" ContentType=\"application/xml\"/><Override PartName=\"/word/document.xml\" ContentType=\"{part}.document.main+xml\"/>\
<Override PartName=\"/word/styles.xml\" ContentType=\"{part}.styles+xml\"/></Types>"
            ),
        ),
        (
            "_rels/.rels",
            format!("{HEAD}<Relationships xmlns=\"{rels}\"><Relationship Id=\"rId1\" Type=\"{rel}/officeDocument\" Target=\"word/document.xml\"/></Relationships>"),
        ),
        (
            "word/_rels/document.xml.rels",
            format!("{HEAD}<Relationships xmlns=\"{rels}\"><Relationship Id=\"rId1\" Type=\"{rel}/styles\" Target=\"styles.xml\"/></Relationships>"),
        ),
        (
            "word/styles.xml",
            format!(
                "{HEAD}<w:styles {W}><w:docDefaults><w:rPrDefault><w:rPr><w:rFonts w:ascii=\"Calibri\" w:hAnsi=\"Calibri\" w:cs=\"Calibri\"/><w:sz w:val=\"22\"/></w:rPr></w:rPrDefault>\
<w:pPrDefault><w:pPr><w:spacing w:after=\"120\"/></w:pPr></w:pPrDefault></w:docDefaults>\
<w:style w:type=\"paragraph\" w:default=\"1\" w:styleId=\"Normal\"><w:name w:val=\"Normal\"/></w:style></w:styles>"
            ),
        ),
        (
            "word/document.xml",
            format!(
                "{HEAD}<w:document {W}><w:body>{body}<w:sectPr><w:pgSz w:w=\"11906\" w:h=\"16838\"/>\
<w:pgMar w:top=\"1134\" w:right=\"1134\" w:bottom=\"1134\" w:left=\"1134\"/></w:sectPr></w:body></w:document>"
            ),
        ),
    ];
    let mut z = zip::ZipWriter::new(std::fs::File::create(path)?);
    for (name, content) in &entries {
        let options: zip::write::SimpleFileOptions = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
        z.start_file(*name, options).map_err(std::io::Error::other)?;
        z.write_all(content.as_bytes())?;
    }
    z.finish().map_err(std::io::Error::other)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> String {
        format!(
            "{BOLD_ON}Invoice{BOLD_OFF} 7\nsecond line\n\nhy-\nphen <&> \u{b}\n{TABLE_ROW}A{CELL}{BOLD_ON}B{BOLD_OFF}\n{TABLE_ROW}1{CELL}2\n\u{c}Page two\n"
        )
    }

    fn write(name: &str, f: impl Fn(&Path) -> std::io::Result<()>) -> Vec<u8> {
        let p = std::env::temp_dir().join(format!("ocr-hotfolder-test-export-{}-{name}", std::process::id()));
        f(&p).unwrap();
        let data = std::fs::read(&p).unwrap();
        let _ = std::fs::remove_file(p);
        data
    }

    #[test]
    fn plain_text() {
        let t = String::from_utf8(write("a.txt", |p| write_txt(p, &sample(), false))).unwrap();
        assert!(t.starts_with("Invoice 7 second line\r\n\r\nhyphen <&>"), "{t:?}");
        assert!(t.contains("A\tB\r\n1\t2") && t.ends_with("\u{c}Page two\r\n"));
        let t = String::from_utf8(write("b.txt", |p| write_txt(p, &sample(), true))).unwrap();
        assert!(t.starts_with("Invoice 7\r\nsecond line\r\n"), "{t:?}");
    }

    #[test]
    fn html_is_escaped() {
        let t = String::from_utf8(write("a.html", |p| write_html(p, "a<b", &sample(), false))).unwrap();
        assert!(t.contains("<title>a&lt;b</title>") && t.contains("<b>Invoice</b> 7") && t.contains("&lt;&amp;&gt;"));
        assert!(t.contains("<td>A</td><td>B</td>") && t.matches("<section>").count() == 2);
    }

    #[test]
    fn word_file_is_complete() {
        let data = write("a.docx", |p| write_docx(p, &sample(), false));
        let mut z = zip::ZipArchive::new(std::io::Cursor::new(data)).unwrap();
        let mut read = |name: &str| std::io::read_to_string(z.by_name(name).unwrap()).unwrap();
        let doc = read("word/document.xml");
        assert!(doc.contains("<w:b/></w:rPr><w:t xml:space=\"preserve\">Invoice</w:t>") && doc.contains("w:type=\"page\""));
        assert!(!doc.contains('\u{b}') && !doc.contains(BOLD_ON) && doc.matches("<w:tc>").count() == 4);
        assert!(read("[Content_Types].xml").contains("styles.xml") && read("word/styles.xml").contains("Normal"));
    }
}
