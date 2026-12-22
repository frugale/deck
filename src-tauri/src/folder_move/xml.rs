use super::config::{compact, rewrite_encoded, translate_json, translate_value, xml_escape};
use anyhow::{ensure, Result};
use std::collections::BTreeMap;

#[derive(Default)]
struct Element {
    name: String,
    attrs: Vec<(String, String)>,
    body: Vec<Node>,
}

enum Node {
    Element(Element),
    Text(String),
    Comment(String),
    Instruction(String),
}

#[cfg(windows)]
fn parse(raw: &[u8]) -> Result<(Element, BTreeMap<String, String>)> {
    use anyhow::Context;
    use std::ptr::null_mut;
    use windows::core::{Interface, PCWSTR};
    use windows::Win32::Data::Xml::XmlLite::*;
    use windows::Win32::Foundation::{S_FALSE, S_OK};
    use windows::Win32::UI::Shell::SHCreateMemStream;

    unsafe {
        let mut pointer = null_mut();
        CreateXmlReader(&IXmlReader::IID, &mut pointer, None)?;
        let reader = IXmlReader::from_raw(pointer);
        let stream = SHCreateMemStream(Some(raw)).context("could not open XML input")?;
        reader.SetProperty(
            XmlReaderProperty_DtdProcessing.0 as u32,
            Some(DtdProcessing_Prohibit.0 as isize),
        )?;
        reader.SetInput(&stream)?;
        let field =
            |read: fn(&IXmlReader, &mut PCWSTR, Option<*mut u32>) -> windows::core::Result<()>| {
                let mut value = PCWSTR::null();
                let mut length = 0;
                read(&reader, &mut value, Some(&mut length))?;
                Ok::<_, anyhow::Error>(if length == 0 {
                    String::new()
                } else {
                    String::from_utf16(std::slice::from_raw_parts(value.0, length as usize))?
                })
            };
        let value = || field(|r, p, n| r.GetValue(p, n));
        let local = || field(|r, p, n| r.GetLocalName(p, n));
        let uri = || field(|r, p, n| r.GetNamespaceUri(p, n));

        let mut namespaces = BTreeMap::<String, String>::new();
        let mut qualified = || -> Result<String> {
            let name = local()?;
            let uri = uri()?;
            if uri.is_empty() {
                return Ok(name);
            }
            let next = namespaces.len();
            let prefix = namespaces
                .entry(uri.clone())
                .or_insert_with(|| match uri.as_str() {
                    "http://www.w3.org/XML/1998/namespace" => "xml".to_owned(),
                    "http://www.w3.org/1999/xhtml" => "html".to_owned(),
                    "http://www.w3.org/1999/02/22-rdf-syntax-ns#" => "rdf".to_owned(),
                    "http://schemas.xmlsoap.org/wsdl/" => "wsdl".to_owned(),
                    "http://www.w3.org/2001/XMLSchema" => "xs".to_owned(),
                    "http://www.w3.org/2001/XMLSchema-instance" => "xsi".to_owned(),
                    "http://purl.org/dc/elements/1.1/" => "dc".to_owned(),
                    _ => format!("ns{next}"),
                });
            Ok(format!("{prefix}:{name}"))
        };

        let mut stack = vec![Element::default()];
        loop {
            let mut kind = XmlNodeType_None;
            let status = reader.Read(Some(&mut kind));
            if status == S_FALSE {
                break;
            }
            status.ok()?;
            let body = &mut stack.last_mut().unwrap().body;
            match kind {
                XmlNodeType_Element => {
                    let empty = reader.IsEmptyElement().as_bool();
                    let mut node = Element {
                        name: qualified()?,
                        ..Default::default()
                    };
                    let mut attr = reader.MoveToFirstAttribute();
                    let had_attrs = attr == S_OK;
                    while attr == S_OK {
                        if uri()? != "http://www.w3.org/2000/xmlns/" {
                            node.attrs.push((qualified()?, value()?));
                        }
                        attr = reader.MoveToNextAttribute();
                    }
                    attr.ok()?;
                    if had_attrs {
                        reader.MoveToElement()?;
                    }
                    if empty {
                        body.push(Node::Element(node));
                    } else {
                        stack.push(node);
                    }
                }
                XmlNodeType_EndElement => {
                    ensure!(stack.len() > 1, "unmatched XML end tag");
                    let node = stack.pop().unwrap();
                    stack.last_mut().unwrap().body.push(Node::Element(node));
                }
                XmlNodeType_Text | XmlNodeType_CDATA | XmlNodeType_Whitespace => {
                    let text = value()?;
                    if let Some(Node::Text(last)) = body.last_mut() {
                        last.push_str(&text);
                    } else {
                        body.push(Node::Text(text));
                    }
                }
                XmlNodeType_Comment => body.push(Node::Comment(value()?)),
                XmlNodeType_ProcessingInstruction => {
                    let (name, value) = (local()?, value()?);
                    let instruction = if value.is_empty() {
                        name
                    } else {
                        format!("{name} {value}")
                    };
                    body.push(Node::Instruction(instruction));
                }
                _ => {}
            }
        }
        ensure!(stack.len() == 1, "incomplete XML document");
        let root = stack
            .pop()
            .unwrap()
            .body
            .into_iter()
            .find_map(|node| match node {
                Node::Element(element) => Some(element),
                _ => None,
            })
            .context("missing XML root element")?;
        Ok((root, namespaces))
    }
}

#[cfg(not(windows))]
fn parse(_: &[u8]) -> Result<(Element, BTreeMap<String, String>)> {
    anyhow::bail!("Windows XML reader is unavailable")
}

pub(super) fn validate(raw: &[u8]) -> Result<()> {
    parse(raw).map(|_| ())
}

fn emit(element: &Element, output: &mut String, namespaces: Option<&BTreeMap<String, String>>) {
    output.push('<');
    output.push_str(&element.name);
    if let Some(namespaces) = namespaces {
        let mut declarations: Vec<_> = namespaces
            .iter()
            .filter(|(_, prefix)| *prefix != "xml")
            .collect();
        declarations.sort_by(|(_, a), (_, b)| a.cmp(b));
        for (uri, prefix) in declarations {
            attribute(output, &format!("xmlns:{prefix}"), uri);
        }
    }
    for (key, value) in &element.attrs {
        attribute(output, key, value);
    }
    if element.body.is_empty() {
        output.push_str(" />");
        return;
    }
    output.push('>');
    for child in &element.body {
        match child {
            Node::Element(element) => emit(element, output, None),
            Node::Text(text) => output.push_str(
                &text
                    .replace('&', "&amp;")
                    .replace('<', "&lt;")
                    .replace('>', "&gt;"),
            ),
            Node::Comment(text) => {
                output.push_str("<!--");
                output.push_str(text);
                output.push_str("-->");
            }
            Node::Instruction(text) => {
                output.push_str("<?");
                output.push_str(text);
                output.push_str("?>");
            }
        }
    }
    output.push_str("</");
    output.push_str(&element.name);
    output.push('>');
}

fn attribute(output: &mut String, key: &str, value: &str) {
    output.push(' ');
    output.push_str(key);
    output.push_str("=\"");
    output.push_str(
        &xml_escape(value)
            .replace('\r', "&#13;")
            .replace('\n', "&#10;")
            .replace('\t', "&#09;"),
    );
    output.push('"');
}

fn jetbrains(element: &mut Element, rewrite: &impl Fn(&str) -> String) -> Result<usize> {
    let mut count = 0;
    for (_, value) in &mut element.attrs {
        let (changed, matches) = translate_value(value, rewrite)?;
        *value = changed;
        count += matches;
    }
    for child in &mut element.body {
        match child {
            Node::Element(node) => count += jetbrains(node, rewrite)?,
            Node::Text(text) => {
                let value = text.trim();
                if !value.is_empty() {
                    let (changed, matches) = translate_value(value, rewrite)?;
                    if matches > 0 {
                        *text = text.replacen(value, &changed, 1);
                        count += matches;
                    }
                }
            }
            _ => {}
        }
    }
    Ok(count)
}

fn offline(
    element: &mut Element,
    rewrite: &impl Fn(&str) -> String,
    active: bool,
) -> Result<usize> {
    let active = active
        || element.name.rsplit(':').next() == Some("CodeContainers.Offline")
        || element
            .attrs
            .iter()
            .any(|(_, value)| value == "CodeContainers.Offline");
    let mut count = 0;
    for (i, node) in element.body.iter_mut().enumerate() {
        match node {
            Node::Element(child) => count += offline(child, rewrite, active)?,
            Node::Text(text) if i == 0 && active => count += offline_json(text, rewrite)?,
            Node::Comment(text) | Node::Instruction(text) if active => {
                count += offline_json(text, rewrite)?
            }
            _ => {}
        }
    }
    Ok(count)
}

fn offline_json(text: &mut String, rewrite: &impl Fn(&str) -> String) -> Result<usize> {
    let Ok(mut data) = serde_json::from_str(text) else {
        return Ok(0);
    };
    let count = translate_json(&mut data, rewrite)?;
    if count > 0 {
        *text = compact(&data);
    }
    Ok(count)
}

pub(super) fn rewrite_jetbrains(
    raw: &[u8],
    rewrite: impl Fn(&str) -> String,
) -> Result<(Vec<u8>, usize)> {
    let (mut root, namespaces) = parse(raw)?;
    let count = jetbrains(&mut root, &rewrite)?;
    if count == 0 {
        return Ok((raw.to_vec(), 0));
    }
    let mut output = if raw.starts_with(b"<?xml") {
        "<?xml version='1.0' encoding='utf-8'?>\n".to_owned()
    } else {
        String::new()
    };
    emit(&root, &mut output, Some(&namespaces));
    Ok((output.into_bytes(), count))
}

pub(super) fn rewrite_vs(raw: &[u8], rewrite: impl Fn(&str) -> String) -> Result<(Vec<u8>, usize)> {
    rewrite_encoded(raw, |text| {
        let trimmed = text.trim_start();
        let (prefix, document) = if trimmed.starts_with("<?xml") {
            let stop = text
                .find("?>")
                .ok_or_else(|| anyhow::anyhow!("invalid XML declaration"))?
                + 2;
            let rest = text[stop..].trim_start();
            text.split_at(text.len() - rest.len())
        } else {
            ("", text)
        };
        let (mut root, namespaces) = parse(document.as_bytes())?;
        let count = offline(&mut root, &rewrite, false)?;
        let mut output = prefix.to_owned();
        emit(&root, &mut output, Some(&namespaces));
        Ok((output, count))
    })
}
