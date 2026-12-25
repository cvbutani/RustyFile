//! Text extraction for PDF and Office (OOXML) documents, so full-text search
//! can index their contents instead of only their file names.

use std::io::Read;
use std::path::Path;

/// Hard cap on the source file size handed to extractors (huge PDFs,
/// decompression bombs).
const MAX_SOURCE_BYTES: u64 = 20 * 1024 * 1024;

/// Cap on extracted text to keep SQLite rows bounded.
const MAX_EXTRACTED_CHARS: usize = 1_000_000;

/// Bounds on OOXML extraction work (source files are capped at 20 MiB).
const MAX_XML_ENTRIES: usize = 10_000;
const MAX_TOTAL_XML_BYTES: u64 = 64 * 1024 * 1024;
#[cfg(not(test))]
const MAX_PDF_OUTPUT_BYTES: usize = 4 * 1024 * 1024;
#[cfg(not(test))]
const PDF_TIMEOUT_SECS: u64 = 30;

/// Extensions this module can extract text from.
pub fn is_extractable(extension: &str) -> bool {
    matches!(extension, "pdf" | "docx" | "pptx" | "xlsx")
}

/// Extracts plain text from a supported document, or `None` when the file is
/// unsupported, too large, unreadable, or yields no text. Never fails.
pub fn extract_text(path: &Path, extension: &str) -> Option<String> {
    let metadata = std::fs::metadata(path).ok()?;
    if !metadata.is_file() || metadata.len() > MAX_SOURCE_BYTES {
        tracing::debug!(
            "Extraction: skipping {} ({} bytes)",
            path.display(),
            metadata.len()
        );
        return None;
    }

    let text = match extension {
        "pdf" => extract_pdf(path),
        "docx" | "pptx" | "xlsx" => extract_ooxml(path, extension),
        _ => None,
    }?;

    let text = text.trim();
    if text.is_empty() {
        return None;
    }

    Some(text.chars().take(MAX_EXTRACTED_CHARS).collect())
}

pub fn maybe_run_pdf_worker() -> Option<i32> {
    let mut args = std::env::args().skip(1);
    if args.next().as_deref() != Some("--internal-extract-pdf") {
        return None;
    }
    let Some(path) = args.next() else {
        return Some(2);
    };
    limit_worker_memory();
    let text = match pdf_extract::extract_text(Path::new(&path)) {
        Ok(text) => text.chars().take(MAX_EXTRACTED_CHARS).collect::<String>(),
        Err(_) => return Some(1),
    };
    use std::io::Write;
    let mut out = std::io::stdout().lock();
    if out.write_all(text.as_bytes()).is_err() {
        return Some(1);
    }
    Some(0)
}

/// Caps the PDF worker's address space so a hostile document fails in the
/// child instead of taking the server's memory.
#[cfg(target_os = "linux")]
fn limit_worker_memory() {
    const MAX_BYTES: libc::rlim_t = 1024 * 1024 * 1024;
    let limit = libc::rlimit {
        rlim_cur: MAX_BYTES,
        rlim_max: MAX_BYTES,
    };
    // SAFETY: `setrlimit` only reads the struct passed to it.
    unsafe {
        libc::setrlimit(libc::RLIMIT_AS, &limit);
    }
}

#[cfg(not(target_os = "linux"))]
fn limit_worker_memory() {}

#[cfg(not(test))]
fn extract_pdf(path: &Path) -> Option<String> {
    use std::process::{Command, Stdio};
    use wait_timeout::ChildExt;

    let exe = std::env::current_exe().ok()?;
    let mut child = Command::new(exe)
        .arg("--internal-extract-pdf")
        .arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let stdout = child.stdout.take()?;
    let reader = std::thread::spawn(move || -> Vec<u8> {
        let mut buf = Vec::new();
        let _ =
            std::io::Read::take(stdout, (MAX_PDF_OUTPUT_BYTES + 1) as u64).read_to_end(&mut buf);
        buf
    });
    let Some(status) = child
        .wait_timeout(std::time::Duration::from_secs(PDF_TIMEOUT_SECS))
        .ok()?
    else {
        let _ = child.kill();
        let _ = child.wait();
        let _ = reader.join();
        return None;
    };
    let bytes = reader.join().ok()?;
    if bytes.len() > MAX_PDF_OUTPUT_BYTES || !status.success() {
        return None;
    }
    String::from_utf8(bytes).ok()
}

#[cfg(test)]
fn extract_pdf(path: &Path) -> Option<String> {
    pdf_extract::extract_text(path)
        .ok()
        .map(|text| text.chars().take(MAX_EXTRACTED_CHARS).collect())
}

fn extract_ooxml(path: &Path, extension: &str) -> Option<String> {
    crate::services::archive::preflight_zip(path).ok()?;
    let file = std::fs::File::open(path).ok()?;
    let mut archive = zip::ZipArchive::new(file).ok()?;
    let mut text = String::new();
    let mut seen_parts = std::collections::HashSet::new();
    let mut total_bytes = 0u64;
    let mut processed = 0usize;
    let mut char_count = 0usize;
    const MAX_XML_ENTRY_BYTES: u64 = 8 * 1024 * 1024;

    for i in 0..archive.len() {
        let Ok(mut entry) = archive.by_index(i) else {
            continue;
        };
        let Ok(name) = entry.name().map(|name| name.into_owned()) else {
            continue;
        };
        if !wanted_xml(&name, extension) {
            continue;
        }
        if !seen_parts.insert(name) {
            continue;
        }
        processed += 1;
        if processed > MAX_XML_ENTRIES {
            break;
        }

        let allowance = MAX_XML_ENTRY_BYTES.min(MAX_TOTAL_XML_BYTES.saturating_sub(total_bytes));
        if allowance == 0 {
            break;
        }
        let mut xml_bytes = Vec::new();
        if entry
            .by_ref()
            .take(allowance + 1)
            .read_to_end(&mut xml_bytes)
            .is_err()
        {
            continue;
        }
        if xml_bytes.len() as u64 > allowance {
            break;
        }
        total_bytes += xml_bytes.len() as u64;
        let xml = String::from_utf8_lossy(&xml_bytes);

        let stripped = strip_xml(&xml);
        let remaining = MAX_EXTRACTED_CHARS.saturating_sub(char_count);
        if remaining == 0 {
            break;
        }
        let mut added = 0usize;
        for ch in stripped.chars().take(remaining) {
            text.push(ch);
            added += 1;
        }
        char_count += added;
        if char_count < MAX_EXTRACTED_CHARS {
            text.push('\n');
            char_count += 1;
        }
        if char_count >= MAX_EXTRACTED_CHARS {
            break;
        }
    }

    (!text.trim().is_empty()).then_some(text)
}

/// Which XML parts hold human-visible text for each OOXML format.
fn wanted_xml(name: &str, extension: &str) -> bool {
    match extension {
        "docx" => name == "word/document.xml",
        "pptx" => name.starts_with("ppt/slides/slide") && name.ends_with(".xml"),
        "xlsx" => name == "xl/sharedStrings.xml",
        _ => false,
    }
}

/// Minimal XML-to-text conversion: keeps text nodes, decodes the predefined
/// entities, and turns paragraph/cell boundaries into newlines.
fn strip_xml(xml: &str) -> String {
    let mut out = String::new();
    let mut rest = xml;

    while let Some(start) = rest.find('<') {
        out.push_str(&decode_entities(&rest[..start]));

        let Some(end) = rest[start..].find('>') else {
            break;
        };
        let tag = &rest[start + 1..start + end];
        let name = tag
            .trim_start_matches('/')
            .split_whitespace()
            .next()
            .unwrap_or("");

        if matches!(name, "w:p" | "a:p" | "si" | "row") {
            out.push('\n');
        }

        rest = &rest[start + end + 1..];
    }
    out.push_str(&decode_entities(rest));

    out
}

fn decode_entities(text: &str) -> String {
    text.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

#[cfg(test)]
mod tests {
    use std::io::Write;
    use std::path::Path;

    use super::*;

    fn write_zip(path: &Path, entries: &[(&str, &str)]) {
        let file = std::fs::File::create(path).unwrap();
        let mut zip = zip::ZipWriter::new(file);
        let options = zip::write::SimpleFileOptions::default();
        for (name, content) in entries {
            zip.start_file(*name, options).unwrap();
            zip.write_all(content.as_bytes()).unwrap();
        }
        zip.finish().unwrap();
    }

    #[test]
    fn recognizes_supported_extensions() {
        for ext in ["pdf", "docx", "pptx", "xlsx"] {
            assert!(is_extractable(ext), "{ext} should be extractable");
        }
        for ext in ["txt", "md", "png", "zip"] {
            assert!(!is_extractable(ext), "{ext} should not be extractable");
        }
    }

    #[test]
    fn strip_xml_keeps_text_and_decodes_entities() {
        let xml = r#"<w:p><w:r><w:t>Quick &amp; brown</w:t></w:r></w:p><w:p><w:t>fox</w:t></w:p>"#;
        let text = strip_xml(xml);
        assert!(text.contains("Quick & brown"), "got: {text}");
        assert!(text.contains("fox"), "got: {text}");
    }

    #[test]
    fn extracts_docx_text() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("doc.docx");
        write_zip(
            &path,
            &[(
                "word/document.xml",
                "<w:document><w:body><w:p><w:r><w:t>The quick brown fox</w:t></w:r></w:p></w:body></w:document>",
            )],
        );

        let text = extract_text(&path, "docx").expect("docx should yield text");
        assert!(text.contains("The quick brown fox"), "got: {text}");
    }

    #[test]
    fn extracts_xlsx_shared_strings() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sheet.xlsx");
        write_zip(
            &path,
            &[(
                "xl/sharedStrings.xml",
                "<sst><si><t>Zebra revenue</t></si><si><t>Firewall costs</t></si></sst>",
            )],
        );

        let text = extract_text(&path, "xlsx").expect("xlsx should yield text");
        assert!(text.contains("Zebra revenue"), "got: {text}");
        assert!(text.contains("Firewall costs"), "got: {text}");
    }

    #[test]
    fn non_document_zips_yield_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("misc.docx");
        write_zip(&path, &[("other/data.xml", "<a>not document text</a>")]);

        assert!(extract_text(&path, "docx").is_none());
    }

    /// Builds a minimal valid PDF (correct xref offsets) with one text line.
    fn build_pdf(text: &str) -> Vec<u8> {
        use std::fmt::Write as _;

        let content = format!("BT /F1 24 Tf 72 720 Td ({text}) Tj ET");
        let objects = [
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>".to_string(),
            format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
        ];

        let mut pdf = String::from("%PDF-1.4\n");
        let mut offsets = Vec::new();
        for (i, object) in objects.iter().enumerate() {
            offsets.push(pdf.len());
            write!(pdf, "{} 0 obj\n{}\nendobj\n", i + 1, object).unwrap();
        }

        let xref_offset = pdf.len();
        write!(pdf, "xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).unwrap();
        for offset in offsets {
            writeln!(pdf, "{offset:010} 00000 n ").unwrap();
        }
        write!(
            pdf,
            "trailer << /Size {} /Root 1 0 R >>\nstartxref\n{xref_offset}\n%%EOF\n",
            objects.len() + 1
        )
        .unwrap();

        pdf.into_bytes()
    }

    #[test]
    fn extracts_pdf_text() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("doc.pdf");
        std::fs::write(&path, build_pdf("Hello PDF world")).unwrap();

        let text = extract_text(&path, "pdf").expect("pdf should yield text");
        assert!(text.contains("Hello PDF world"), "got: {text}");
    }
}
