//! Reads tasks and settings written by versions before 0.2, which had many more options.
//! What no longer exists is replaced by the nearest thing there is. Where that would change
//! what a task does, the task is switched off and a note says what to look at.

use crate::model::*;
use crate::tr;
use serde_json::Value;

/// A task written by a version before 0.2.
pub fn is_old(v: &Value) -> bool {
    v.get("open").is_some() || v.get("saveSteps").is_some()
}

/// A stored or imported task of any version, with a note if it needs attention.
pub fn task(v: Value) -> Result<(Task, Option<String>), String> {
    let (mut t, notes) = if is_old(&v) { old_task(&v) } else { (serde_json::from_value(v).map_err(|e| e.to_string())?, vec![]) };
    // The first editor took any code; only these can be read (and shown).
    t.processing.languages.retain(|l| crate::engine::is_language(l));
    if t.processing.languages.is_empty() {
        t.processing.languages = Processing::default().languages;
    }
    if notes.is_empty() {
        return Ok((t, None));
    }
    t.enabled = false;
    let (name, list) = (&t.name, notes.join(" "));
    let note = tr!(
        "The task \"{name}\" is from an older version and has been switched off: {list} Please check it and switch it on again.",
        "Die Aufgabe „{name}“ stammt aus einer älteren Version und wurde ausgeschaltet: {list} Bitte prüfen und wieder einschalten."
    );
    Ok((t, Some(note)))
}

fn old_task(v: &Value) -> (Task, Vec<String>) {
    let mut notes = Vec::new();
    let text = |v: &Value, key: &str| v[key].as_str().unwrap_or("").trim().to_string();
    let on = |v: &Value, key: &str, or: bool| v[key].as_bool().unwrap_or(or);

    let open = &v["open"];
    let mut input = Input {
        folder: text(open, "folderPath"),
        subfolders: on(open, "processSubfolders", false),
        combine: if matches!(open["fileSplitMode"].as_str(), None | Some("documentOnFile")) { Combine::File } else { Combine::Folder },
        originals: match open["postProcessAction"].as_str() {
            Some("nothing") => Originals::Keep,
            Some("remove") => Originals::Delete,
            _ => Originals::Move,
        },
        done_folder: text(open, "processedFilesFolder"),
        error_folder: text(open, "errorFilesFolder"),
    };
    if open["folderType"].as_str() == Some("ftp") {
        let host = text(open, "ftpHost");
        notes.push(tr!("FTP folders ({host}) are no longer supported.", "FTP-Ordner ({host}) werden nicht mehr unterstützt."));
        input.folder.clear();
    }

    // "images" stood for all pictures and PDF files, which is what is read now.
    let kind = text(open, "fileType");
    if !["", "images", "all"].contains(&kind.as_str()) {
        notes.push(tr!(
            "It only took files of the type {kind}, now it takes all pictures and PDF files in its folder.",
            "Bisher nahm sie nur Dateien vom Typ {kind}, jetzt alle Bilder und PDF-Dateien im Ordner."
        ));
    }

    let old = &v["schedule"];
    let mut start = Start {
        time: Some(text(old, "startTime")).filter(|t| !t.is_empty()).unwrap_or_else(|| "20:00".into()),
        month_day: old["dayOfMonthNumber"].as_u64().unwrap_or(1).clamp(1, 31) as u32,
        ..Start::default()
    };
    match old["startType"].as_str() {
        Some("everyDay") => start.when = When::Weekly,
        Some("everyWeek") => {
            start.when = When::Weekly;
            for (i, day) in start.days.iter_mut().enumerate() {
                *day = old["weekDays"][i].as_bool().unwrap_or(false);
            }
        }
        Some("everyMonth") => {
            start.when = When::Monthly;
            let all = old["months"].as_array().is_none_or(|m| m.iter().all(|b| b.as_bool() != Some(false)));
            if !all || !matches!(old["monthOrdinal"].as_str(), None | Some("explicitNumber")) {
                let day = start.month_day;
                notes.push(tr!(
                    "Its monthly start is now simply day {day} of every month.",
                    "Der monatliche Start ist jetzt einfach Tag {day} jedes Monats."
                ));
            }
        }
        Some("once") => notes.push(tr!("Starting once at a fixed time is no longer possible.", "Ein einmaliger Start zu einer festen Zeit ist nicht mehr möglich.")),
        _ => {}
    }

    if !matches!(v["process"]["stepMode"].as_str(), None | Some("analyzeRecognize")) {
        notes.push(tr!("The text is now always read.", "Der Text wird jetzt immer erkannt."));
    }
    if v["process"]["autoAnalyzeBlocks"].as_bool() == Some(false) && !text(&v["process"], "zones").is_empty() {
        notes.push(tr!("Areas of the page can no longer be chosen, the whole page is read.", "Seitenbereiche lassen sich nicht mehr auswählen, gelesen wird die ganze Seite."));
    }
    let (rec, pre) = (&v["process"]["recognition"], &v["process"]["preprocess"]);
    let marks = ["removeFoldMarks", "removeHoleMarks", "removeSpecks"].map(|k| on(pre, k, false));
    let clean = marks.contains(&true) || on(pre, "whitenBackground", false) || on(pre, "removeScanLines", false);
    let straight = on(pre, "deskew", true) || on(pre, "correctOrientation", true) || on(pre, "useRecommended", true);
    let mut processing = Processing {
        accuracy: if on(rec, "thorough", true) { Accuracy::Accurate } else { Accuracy::Fast },
        page: if clean {
            PageImage::Clean
        } else if straight {
            PageImage::Straight
        } else {
            PageImage::Original
        },
        folds: !clean || marks[0],
        // Before 0.1.1 there was no such option: fold lines then stood for both.
        holes: !clean || on(pre, "removeHoleMarks", marks[0]),
        dust: !clean || marks[2],
        drop_blank_pages: on(pre, "removeBlankPages", false),
        split_spreads: on(pre, "splitFacingPages", false),
        flatten: on(pre, "straightenLines", false) || on(pre, "correctTrapezoid", false),
        barcodes: on(rec, "barcodesToText", false),
        redo_pdf_text: rec["pdfMode"].as_str() == Some("useOcr"),
        hold_below: rec["reviewBelow"].as_u64().unwrap_or(0).min(100) as u8,
        corrections: rec["corrections"].as_str().unwrap_or("").to_string(),
        ..Processing::default()
    };
    if let Some(l) = v["process"]["languages"].as_array() {
        processing.languages = l.iter().filter_map(|x| x.as_str().map(str::to_string)).collect();
    }

    let mut outputs = Vec::new();
    for s in v["saveSteps"].as_array().into_iter().flatten() {
        let old_format = if s["kind"].as_str() == Some("images") { "images" } else { s["exportFormat"].as_str().unwrap_or("pdf") };
        let pdf = &s["pdf"];
        let format = match old_format {
            "pdf" | "pdfa" => Format::Pdf,
            "txt" => Format::Txt,
            "docx" => Format::Docx,
            "htm" => Format::Html,
            other => {
                let (was, format) = (if other == "images" { tr!("page images", "Seitenbilder") } else { other.to_uppercase() }, if matches!(other, "rtf" | "odt") { Format::Docx } else { Format::Pdf });
                let now = format.label();
                notes.push(tr!("The output format {was} no longer exists, it is now {now}.", "Das Ausgabeformat {was} gibt es nicht mehr, eingestellt ist jetzt {now}."));
                format
            }
        };
        let encrypted = on(pdf, "encrypt", false);
        let password = if encrypted { pdf["userPassword"].as_str().unwrap_or("").to_string() } else { String::new() };
        if format == Format::Pdf && encrypted && password.is_empty() {
            notes.push(tr!("PDF permissions without a password to open are no longer supported.", "PDF-Berechtigungen ohne Kennwort zum Öffnen werden nicht mehr unterstützt."));
        }
        outputs.push(Output {
            uid: text(s, "uid"),
            format,
            folder: text(s, "savePath"),
            name: old_name(s["exportName"].as_str().unwrap_or("")),
            pdf: PdfOptions {
                size: match pdf["profile"].as_str() {
                    Some("minSize") => PdfSize::Small,
                    Some("lossless") | Some("maxQuality") => PdfSize::Lossless,
                    _ => PdfSize::Balanced,
                },
                grayscale: on(pdf, "grayscale", false),
                // PDF/A never had a password: the password won.
                archive: password.is_empty() && (old_format == "pdfa" || !text(pdf, "pdfaVersion").is_empty()),
                password,
            },
            line_breaks: on(&s["text"], "keepLineBreaks", false),
        });
    }
    if outputs.is_empty() {
        outputs.push(Output::default());
    }
    let t = Task { id: text(v, "id"), name: text(v, "name"), enabled: on(v, "enabled", false), input, start, processing, outputs };
    (t, notes)
}

/// `[F]_[D]` was the form of file name patterns. The date keeps the form it had.
fn old_name(pattern: &str) -> String {
    let mut s = pattern.to_string();
    for (old, new) in [("[F]", "{name}"), ("[X]", "{ext}"), ("[D]", "{day}.{month}.{year}"), ("[T]", "{time}"), ("[#]", "{number}")] {
        s = s.replace(old, new).replace(&old.to_lowercase(), new);
    }
    if s.trim().is_empty() { "{name}".into() } else { s }
}

/// Settings of any version. German was the only language before 0.2, and it stays.
pub fn settings(v: Value) -> Result<Settings, String> {
    if v.get("settingsVersion").is_none() && v.get("processorCount").is_none() && v.get("fileStableSecs").is_none() {
        return serde_json::from_value::<Settings>(v).map(Settings::checked).map_err(|e| e.to_string());
    }
    let d = Settings::default();
    let number = |key: &str| v[key].as_u64().map(|n| n as usize);
    Ok(Settings {
        language: "de".into(),
        // 3 was the default and rather short for scanners that pause between pages.
        settle_secs: number("fileStableSecs").filter(|&n| n != 3).map(|n| n as u64).unwrap_or(d.settle_secs),
        attempts: number("maxAttempts").map(|n| n as u32).unwrap_or(d.attempts),
        // Version 0 meant "all processors", which is what overloaded computers.
        parallel: if v["settingsVersion"].as_u64().unwrap_or(0) == 0 { d.parallel } else { number("processorCount").unwrap_or(d.parallel) },
        cores: number("ocrThreads").unwrap_or(d.cores),
        keep_logs: number("keepLogs").unwrap_or(d.keep_logs),
        webhook: v["notifyWebhook"].as_str().unwrap_or("").to_string(),
    }
    .checked())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn old() -> Value {
        json!({"id":"t1","name":"Scans","description":"x","enabled":true,
          "schedule":{"startType":"everyMinute","startTime":"08:00","watchIntervalSecs":60},
          "open":{"folderType":"local","folderPath":"/scans/in","processSubfolders":true,"fileType":"images","postProcessAction":"move","processedFilesFolder":"/scans/done","fileSplitMode":"documentOnFile"},
          "process":{"languages":["deu"],"recognition":{"thorough":true,"qualityMode":true,"pdfMode":"auto","corrections":"a = b"},
            "preprocess":{"deskew":true,"whitenBackground":true,"removeFoldMarks":true,"removeHoleMarks":false,"removeSpecks":true,"removeBlankPages":true}},
          "saveSteps":[{"uid":"s1","kind":"document","exportFormat":"pdf","savePath":"/scans/out","exportName":"[F]_[d]","pdf":{"profile":"lossless","grayscale":true}}]})
    }

    #[test]
    fn old_task_keeps_what_it_does() {
        let (t, note) = task(old()).unwrap();
        assert_eq!(note, None);
        assert!(t.enabled && t.input.subfolders && t.input.originals == Originals::Move);
        assert_eq!((t.input.folder.as_str(), t.input.done_folder.as_str(), t.input.error_folder.as_str()), ("/scans/in", "/scans/done", ""));
        assert_eq!(t.start.when, When::Arrival);
        let p = &t.processing;
        assert_eq!((p.page, p.folds, p.holes, p.dust, p.drop_blank_pages), (PageImage::Clean, true, false, true, true));
        assert_eq!((p.languages.len(), p.corrections.as_str()), (1, "a = b"));
        let o = &t.outputs[0];
        assert_eq!((o.uid.as_str(), o.format, o.pdf.size, o.pdf.grayscale), ("s1", Format::Pdf, PdfSize::Lossless, true));
        assert_eq!(o.name, "{name}_{day}.{month}.{year}");
        // Written and read again it is a task of this version.
        let (again, note) = task(serde_json::to_value(&t).unwrap()).unwrap();
        assert!(note.is_none() && again.outputs[0].name == o.name && again.enabled);
    }

    #[test]
    fn what_would_change_switches_the_task_off() {
        let mut ftp = old();
        ftp["open"]["folderType"] = json!("ftp");
        ftp["open"]["ftpHost"] = json!("archive.local");
        let (t, note) = task(ftp).unwrap();
        assert!(!t.enabled && t.input.folder.is_empty());
        assert!(note.unwrap().contains("archive.local"));

        let mut sheet = old();
        sheet["saveSteps"][0]["exportFormat"] = json!("xlsx");
        let (t, note) = task(sheet).unwrap();
        assert!(!t.enabled && t.outputs[0].format == Format::Pdf && note.unwrap().contains("XLSX"));

        let mut last = old();
        last["schedule"] = json!({"startType":"everyMonth","monthOrdinal":"last","monthDayKind":"workday","startTime":"18:00"});
        let (t, note) = task(last).unwrap();
        assert!(!t.enabled && note.is_some() && t.start.when == When::Monthly && t.start.time == "18:00");
    }

    #[test]
    fn options_that_are_gone_are_named() {
        let mut one = old();
        one["open"]["fileType"] = json!("tiff");
        let (t, note) = task(one).unwrap();
        assert!(!t.enabled && note.is_some(), "it would read more files than before");
        let mut v = serde_json::to_value(Task::default()).unwrap();
        v["processing"]["languages"] = json!(["deu", "xyz", "<b>"]);
        assert_eq!(task(v.clone()).unwrap().0.processing.languages, ["deu"]);
        v["processing"]["languages"] = json!(["xyz"]);
        assert_eq!(task(v).unwrap().0.processing.languages, Processing::default().languages);
    }

    #[test]
    fn passwords_survive() {
        let mut v = old();
        v["saveSteps"][0]["pdf"] = json!({"encrypt":true,"userPassword":"offen","ownerPassword":"x","pdfaVersion":"2"});
        let (t, note) = task(v).unwrap();
        assert!(note.is_none() && t.outputs[0].pdf.password == "offen" && !t.outputs[0].pdf.archive);
    }

    #[test]
    fn old_settings_stay_german() {
        let s = settings(json!({"processorCount":0,"settingsVersion":1,"fileStableSecs":3,"maxAttempts":5,"ocrThreads":2,"keepLogs":9,"notifyWebhook":"http://ha/x"})).unwrap();
        assert_eq!((s.language.as_str(), s.settle_secs, s.attempts, s.parallel, s.cores, s.keep_logs), ("de", 10, 5, 1, 2, 9));
        assert_eq!(s.webhook, "http://ha/x");
        let s = settings(json!({"language":"en","settleSecs":4})).unwrap();
        assert_eq!((s.language.as_str(), s.settle_secs), ("en", 4));
        assert_eq!(settings(json!({})).unwrap().settle_secs, 10);
    }
}
