//! An SVG reader for the oracle tests: enough of XML to read the
//! elements, attributes, and text that edson and Pele write.

#![allow(dead_code)] // each test uses part of it

use std::collections::BTreeMap;

/// An SVG element: its name, attributes, and text.
#[derive(Debug, Default)]
pub struct Element {
    pub name: String,
    pub attrs: BTreeMap<String, String>,
    pub text: String,
}

impl Element {
    pub fn num(&self, key: &str) -> f32 {
        self.attrs
            .get(key)
            .and_then(|v| v.parse().ok())
            .unwrap_or_default()
    }

    pub fn class(&self) -> &str {
        self.attrs.get("class").map_or("", String::as_str)
    }
}

/// The elements of an SVG, in document order; a text element's tspans
/// are joined into its text with newlines.
pub fn elements(svg: &str) -> Vec<Element> {
    let mut out: Vec<Element> = Vec::new();
    let mut rest = svg;
    let mut in_text = false;
    while let Some(start) = rest.find('<') {
        let chunk = &rest[..start];
        if in_text && !chunk.trim().is_empty() {
            let text = &mut out.last_mut().expect("a text element").text;
            if !text.is_empty() {
                text.push('\n');
            }
            text.push_str(&chunk.replace("&amp;", "&").replace("&lt;", "<"));
        }
        let end = rest[start..].find('>').expect("a closed tag") + start;
        let tag = &rest[start + 1..end];
        rest = &rest[end + 1..];
        if tag.starts_with('/') {
            if tag == "/text" {
                in_text = false;
            }
            continue;
        }
        let name: String = tag.chars().take_while(|c| c.is_alphanumeric()).collect();
        if name == "tspan" {
            continue;
        }
        let mut attrs = BTreeMap::new();
        let mut s = &tag[name.len()..];
        while let Some(eq) = s.find("=\"") {
            let key = s[..eq].trim().to_string();
            let value_end = s[eq + 2..].find('"').expect("a closed attribute") + eq + 2;
            attrs.insert(key, s[eq + 2..value_end].to_string());
            s = &s[value_end + 1..];
        }
        if name == "text" {
            in_text = true;
        }
        out.push(Element {
            name,
            attrs,
            text: String::new(),
        });
    }
    out
}

/// The points of an SVG path's `d`, as x, y pairs in absolute
/// coordinates: `H` and `V` take the coordinate they leave out from the
/// point before. Handles the M, L, H, V, C, and Z commands Pele writes.
pub fn path_points(d: &str) -> Vec<f64> {
    let mut out: Vec<f64> = Vec::new();
    let mut command = 'M';
    let mut numbers: Vec<f64> = Vec::new();
    let flush = |command: char, numbers: &mut Vec<f64>, out: &mut Vec<f64>| {
        let (x, y) = match out.len() {
            0 | 1 => (0., 0.),
            n => (out[n - 2], out[n - 1]),
        };
        match command {
            'H' => numbers.iter().for_each(|&v| out.extend([v, y])),
            'V' => numbers.iter().for_each(|&v| out.extend([x, v])),
            _ => out.append(numbers),
        }
        numbers.clear();
    };
    let mut token = String::new();
    for c in d.chars().chain(std::iter::once(' ')) {
        if c.is_ascii_digit() || c == '.' || (c == '-' && token.is_empty()) {
            token.push(c);
            continue;
        }
        if !token.is_empty() {
            numbers.push(token.parse().expect("a number"));
            token.clear();
        }
        if c == '-' {
            token.push(c);
        } else if c.is_ascii_alphabetic() {
            flush(command, &mut numbers, &mut out);
            command = c.to_ascii_uppercase();
        }
    }
    flush(command, &mut numbers, &mut out);
    out
}
