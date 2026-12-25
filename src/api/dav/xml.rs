//! Reads the small XML bodies WebDAV clients send, into a bounded tree.

use axum::http::StatusCode;
use quick_xml::events::{BytesStart, Event};
use quick_xml::name::ResolveResult;
use quick_xml::reader::NsReader;

/// Elements in one body. Real requests name a few dozen properties.
const MAX_ELEMENTS: usize = 256;
const MAX_DEPTH: usize = 16;
/// Longest element name or namespace echoed back.
const MAX_NAME_BYTES: usize = 256;

#[derive(Debug, Default)]
pub(super) struct Element {
    /// Namespace URI; empty for none.
    pub ns: String,
    pub name: String,
    /// Character data directly inside the element.
    pub text: String,
    pub children: Vec<Element>,
}

impl Element {
    pub fn is_dav(&self, name: &str) -> bool {
        self.ns == "DAV:" && self.name == name
    }

    pub fn child(&self, name: &str) -> Option<&Self> {
        self.children.iter().find(|c| c.is_dav(name))
    }
}

/// Parses a whole document. A DTD, and so every custom entity, is refused:
/// nothing is ever expanded.
pub(super) fn parse(body: &[u8]) -> Result<Element, StatusCode> {
    const BAD: StatusCode = StatusCode::BAD_REQUEST;
    const TOO_BIG: StatusCode = StatusCode::PAYLOAD_TOO_LARGE;

    let text = std::str::from_utf8(body).map_err(|_| BAD)?;
    let mut reader = NsReader::from_str(text);
    let mut open: Vec<Element> = Vec::new();
    let mut root = None;
    let mut elements = 0;

    loop {
        let (namespace, event) = reader.read_resolved_event().map_err(|_| BAD)?;
        let closed = match event {
            Event::Start(ref start) | Event::Empty(ref start) => {
                elements += 1;
                if elements > MAX_ELEMENTS || open.len() >= MAX_DEPTH {
                    return Err(TOO_BIG);
                }
                if root.is_some() {
                    return Err(BAD);
                }
                let element = element(&namespace, start)?;
                if matches!(event, Event::Empty(_)) {
                    Some(element)
                } else {
                    open.push(element);
                    None
                }
            }
            // The reader has already checked that the names match.
            Event::End(_) => Some(open.pop().ok_or(BAD)?),
            Event::Text(ref data) => {
                append(&mut open, &data.decode().map_err(|_| BAD)?);
                None
            }
            Event::CData(ref data) => {
                append(&mut open, &data.decode().map_err(|_| BAD)?);
                None
            }
            Event::GeneralRef(ref reference) => {
                let resolved = match reference.resolve_char_ref().map_err(|_| BAD)? {
                    Some(c) => c,
                    None => match &*reference.decode().map_err(|_| BAD)? {
                        "amp" => '&',
                        "lt" => '<',
                        "gt" => '>',
                        "quot" => '"',
                        "apos" => '\'',
                        _ => return Err(BAD),
                    },
                };
                append(&mut open, resolved.encode_utf8(&mut [0; 4]));
                None
            }
            Event::DocType(_) => return Err(BAD),
            Event::Eof => break,
            Event::Decl(_) | Event::PI(_) | Event::Comment(_) => None,
        };
        if let Some(element) = closed {
            match open.last_mut() {
                Some(parent) => parent.children.push(element),
                None => root = Some(element),
            }
        }
    }

    if !open.is_empty() {
        return Err(BAD);
    }
    root.ok_or(BAD)
}

fn append(open: &mut [Element], data: &str) {
    if let Some(element) = open.last_mut() {
        element.text.push_str(data);
    }
}

fn element(namespace: &ResolveResult<'_>, start: &BytesStart<'_>) -> Result<Element, StatusCode> {
    const BAD: StatusCode = StatusCode::BAD_REQUEST;
    let ns: &[u8] = match namespace {
        ResolveResult::Bound(ns) => ns.as_ref(),
        ResolveResult::Unbound => b"",
        ResolveResult::Unknown(_) => return Err(BAD),
    };
    let local = start.local_name();
    let name: &[u8] = local.as_ref();
    if ns.len() > MAX_NAME_BYTES || name.len() > MAX_NAME_BYTES {
        return Err(StatusCode::PAYLOAD_TOO_LARGE);
    }
    let name = std::str::from_utf8(name).map_err(|_| BAD)?;
    // The name is written back into responses, so it must be safe there.
    if name.is_empty()
        || !name
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | '.'))
    {
        return Err(BAD);
    }
    Ok(Element {
        ns: std::str::from_utf8(ns).map_err(|_| BAD)?.to_string(),
        name: name.to_string(),
        ..Element::default()
    })
}

/// Text made safe for element content and attribute values. Characters XML
/// cannot carry are replaced.
pub(super) fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\t' | '\n' | '\r' => out.push(c),
            c if c < ' ' || matches!(c, '\u{fffe}' | '\u{ffff}') => out.push('\u{fffd}'),
            c => out.push(c),
        }
    }
    out
}
