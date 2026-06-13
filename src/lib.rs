pub mod parser;

use std::io::Cursor;

pub fn is_pdf_encrypted(data: &[u8]) -> bool {
    lopdf::Document::load_from(Cursor::new(data))
        .map(|doc| doc.is_encrypted())
        .unwrap_or(false)
}

pub fn decrypt_pdf_bytes(
    data: &[u8],
    password: &str,
) -> Result<Vec<u8>, Box<dyn std::error::Error + Send + Sync>> {
    let mut doc =
        lopdf::Document::load_mem_with_options(data, lopdf::LoadOptions::with_password(password))?;
    let mut buf = Vec::new();
    doc.save_to(&mut buf)?;
    Ok(buf)
}

pub fn extract_text_from_pdf_bytes(
    data: &[u8],
) -> Result<String, Box<dyn std::error::Error + Send + Sync + 'static>> {
    let doc = lopdf::Document::load_from(Cursor::new(data))?;
    let mut xobject_cache = std::collections::HashMap::new();
    let mut all_lines = Vec::new();
    for page_id in doc.page_iter() {
        let (resources_opt, resource_ids) = doc.get_page_resources(page_id)?;
        let content_ids = doc.get_page_contents(page_id);
        for cid in &content_ids {
            if let Ok(obj) = doc.get_object(*cid) {
                if let Ok(stream) = obj.as_stream() {
                    let data = stream
                        .decompressed_content()
                        .unwrap_or_else(|_| stream.content.clone());
                    let page_lines = extract_lines_with_xobjects(
                        &data,
                        &doc,
                        resources_opt,
                        &resource_ids,
                        &mut xobject_cache,
                    )?;
                    all_lines.extend(page_lines);
                }
            }
        }
    }
    Ok(all_lines.join("\n"))
}

fn get_xobject_content(
    doc: &lopdf::Document,
    name: &str,
    resources_opt: Option<&lopdf::Dictionary>,
    resource_ids: &[lopdf::ObjectId],
    cache: &mut std::collections::HashMap<lopdf::ObjectId, Vec<u8>>,
) -> Option<Vec<u8>> {
    let find_in_resources = |res: &lopdf::Dictionary| -> Option<lopdf::ObjectId> {
        res.get(b"XObject")
            .ok()
            .and_then(|o| o.as_dict().ok())
            .and_then(|xobjs| xobjs.get(name.as_bytes()).ok())
            .and_then(|o| o.as_reference().ok())
    };

    let xobj_id = if let Some(res) = resources_opt {
        find_in_resources(res)
    } else {
        None
    };

    let xobj_id = xobj_id.or_else(|| {
        resource_ids
            .iter()
            .find_map(|rid| doc.get_dictionary(*rid).ok().and_then(find_in_resources))
    })?;

    if let Some(content) = cache.get(&xobj_id) {
        return Some(content.clone());
    }

    let obj = doc.get_object(xobj_id).ok()?;
    let stream = obj.as_stream().ok()?;
    let subtype = stream.dict.get(b"Subtype").ok()?.as_name().ok()?;
    if subtype != b"Form" {
        return None;
    }
    let data = stream
        .decompressed_content()
        .unwrap_or_else(|_| stream.content.clone());
    cache.insert(xobj_id, data.clone());
    Some(data)
}

fn extract_lines_with_xobjects(
    content: &[u8],
    doc: &lopdf::Document,
    resources_opt: Option<&lopdf::Dictionary>,
    resource_ids: &[lopdf::ObjectId],
    xobject_cache: &mut std::collections::HashMap<lopdf::ObjectId, Vec<u8>>,
) -> Result<Vec<String>, Box<dyn std::error::Error + Send + Sync + 'static>> {
    let s = String::from_utf8_lossy(content);
    let b = s.as_bytes();
    let mut lines = Vec::new();
    let mut current = String::new();
    let mut cum_y: Option<f64> = None;
    let mut prev_cum_y: Option<f64> = None;
    let mut i = 0;

    while i < b.len() {
        // Skip whitespace to find the start of next token
        if b[i] == b' ' || b[i] == b'\n' || b[i] == b'\r' || b[i] == b'\t' {
            i += 1;
            continue;
        }

        // Handle BT (begin text) — reset cumulative y tracking
        if b[i] == b'B' && i + 2 <= b.len() && &s[i..i + 2] == "BT" {
            cum_y = None;
            prev_cum_y = None;
            i += 2;
            continue;
        }

        // Name token — check for Do operator pattern: /Name Do
        if b[i] == b'/' {
            i += 1;
            let name_start = i;
            while i < b.len()
                && (b[i].is_ascii_alphanumeric() || b[i] == b'_' || b[i] == b'.' || b[i] == b'#')
            {
                i += 1;
            }
            let name_slice = &s[name_start..i];
            // Skip whitespace after the name
            while i < b.len() && (b[i] == b' ' || b[i] == b'\n' || b[i] == b'\r' || b[i] == b'\t') {
                i += 1;
            }
            // Check if followed by "Do"
            if i + 2 <= b.len() && &s[i..i + 2] == "Do" {
                i += 2;
                // Process the XObject inline
                if let Some(xobj_content) =
                    get_xobject_content(doc, name_slice, resources_opt, resource_ids, xobject_cache)
                {
                    let xobj_lines = extract_lines_basic(&xobj_content);
                    for line in &xobj_lines {
                        if !current.trim().is_empty() {
                            lines.push(current.trim().to_string());
                            current = String::new();
                        }
                        current.push_str(line);
                        if !current.trim().is_empty() {
                            lines.push(current.trim().to_string());
                            current = String::new();
                        }
                    }
                }
                continue;
            }
            continue;
        }

        if b[i] == b'(' {
            let start = i;
            let mut depth = 1i32;
            let mut j = i + 1;
            while j < b.len() && depth > 0 {
                if b[j] == b'\\' && j + 1 < b.len() {
                    j += 2;
                    continue;
                }
                if b[j] == b'(' {
                    depth += 1;
                } else if b[j] == b')' {
                    depth -= 1;
                }
                j += 1;
            }
            let after = s[j..].trim_start();
            if after.starts_with("Tj") {
                let inner = &s[start + 1..j - 1];
                let text = inner
                    .replace("\\(", "(")
                    .replace("\\)", ")")
                    .replace("\\\\", "\\");
                if !current.is_empty() {
                    current.push(' ');
                }
                current.push_str(text.trim());
            }
            i = j;
            continue;
        }

        if b[i] == b'[' {
            let j = match s[i..].find(']') {
                Some(pos) => i + pos + 1,
                None => {
                    i += 1;
                    continue;
                }
            };
            let after = s[j..].trim_start();
            if after.starts_with("TJ") {
                let array_content = &s[i + 1..j - 1];
                let mut array_text = String::new();
                let mut ci = 0;
                let arr_bytes = array_content.as_bytes();
                while ci < arr_bytes.len() {
                    if arr_bytes[ci] == b'(' {
                        let mut depth = 1i32;
                        let mut cj = ci + 1;
                        while cj < arr_bytes.len() && depth > 0 {
                            if arr_bytes[cj] == b'\\' && cj + 1 < arr_bytes.len() {
                                cj += 2;
                                continue;
                            }
                            if arr_bytes[cj] == b'(' {
                                depth += 1;
                            } else if arr_bytes[cj] == b')' {
                                depth -= 1;
                            }
                            cj += 1;
                        }
                        let inner = &array_content[ci + 1..cj - 1];
                        let text = inner
                            .replace("\\(", "(")
                            .replace("\\)", ")")
                            .replace("\\\\", "\\");
                        array_text.push_str(text.trim());
                        ci = cj;
                    } else {
                        ci += 1;
                    }
                }
                if !current.is_empty() {
                    current.push(' ');
                }
                current.push_str(array_text.trim());
            }
            i = j;
            continue;
        }

        if b[i].is_ascii_digit() || b[i] == b'-' || b[i] == b'.' {
            let rest = &s[i..];
            if let Some((_x, y_delta, len)) = parse_td_coords(rest) {
                let new_cum_y = match cum_y {
                    Some(cy) => cy + y_delta,
                    None => y_delta,
                };

                if let Some(prev) = prev_cum_y {
                    if (new_cum_y - prev).abs() > 3.0 && !current.trim().is_empty() {
                        lines.push(current.trim().to_string());
                        current = String::new();
                    }
                }

                prev_cum_y = Some(new_cum_y);
                cum_y = Some(new_cum_y);
                i += len;
                continue;
            }
        }

        i += 1;
    }

    if !current.trim().is_empty() {
        lines.push(current.trim().to_string());
    }

    Ok(lines)
}

fn extract_lines_basic(content: &[u8]) -> Vec<String> {
    let s = String::from_utf8_lossy(content);
    let b = s.as_bytes();
    let mut result = Vec::new();
    let mut i = 0;

    while i < b.len() {
        if b[i] == b'/' {
            i += 1;
            while i < b.len()
                && (b[i].is_ascii_alphanumeric() || b[i] == b'_' || b[i] == b'.' || b[i] == b'#')
            {
                i += 1;
            }
            while i < b.len() && (b[i] == b' ' || b[i] == b'\n' || b[i] == b'\r' || b[i] == b'\t') {
                i += 1;
            }
            if i + 2 <= b.len() && &s[i..i + 2] == "Do" {
                i += 2;
                continue;
            }
            continue;
        }

        if b[i] == b'(' {
            let mut depth = 1i32;
            let start = i;
            let mut j = i + 1;
            while j < b.len() && depth > 0 {
                if b[j] == b'\\' && j + 1 < b.len() {
                    j += 2;
                    continue;
                }
                if b[j] == b'(' {
                    depth += 1;
                } else if b[j] == b')' {
                    depth -= 1;
                }
                j += 1;
            }
            let after = s[j..].trim_start();
            if after.starts_with("Tj") {
                let inner = &s[start + 1..j - 1];
                let text = inner
                    .replace("\\(", "(")
                    .replace("\\)", ")")
                    .replace("\\\\", "\\");
                result.push(text.trim().to_string());
            }
            i = j;
            continue;
        }

        if b[i] == b'[' {
            let j = match s[i..].find(']') {
                Some(pos) => i + pos + 1,
                None => {
                    i += 1;
                    continue;
                }
            };
            let after = s[j..].trim_start();
            if after.starts_with("TJ") {
                let array_content = &s[i + 1..j - 1];
                let mut array_text = String::new();
                let mut ci = 0;
                let arr_bytes = array_content.as_bytes();
                while ci < arr_bytes.len() {
                    if arr_bytes[ci] == b'(' {
                        let mut depth = 1i32;
                        let mut cj = ci + 1;
                        while cj < arr_bytes.len() && depth > 0 {
                            if arr_bytes[cj] == b'\\' && cj + 1 < arr_bytes.len() {
                                cj += 2;
                                continue;
                            }
                            if arr_bytes[cj] == b'(' {
                                depth += 1;
                            } else if arr_bytes[cj] == b')' {
                                depth -= 1;
                            }
                            cj += 1;
                        }
                        let inner = &array_content[ci + 1..cj - 1];
                        let text = inner
                            .replace("\\(", "(")
                            .replace("\\)", ")")
                            .replace("\\\\", "\\");
                        array_text.push_str(text.trim());
                        ci = cj;
                    } else {
                        ci += 1;
                    }
                }
                result.push(array_text.trim().to_string());
            }
            i = j;
            continue;
        }

        i += 1;
    }

    result
}

fn parse_td_coords(s: &str) -> Option<(f64, f64, usize)> {
    use winnow::ascii::{float, space0, space1};
    use winnow::Parser;
    let mut input = s;
    let (x, _, y): (f64, _, f64) = (
        float::<_, f64, winnow::error::ContextError>,
        space1::<_, winnow::error::ContextError>,
        float::<_, f64, winnow::error::ContextError>,
    )
        .parse_next(&mut input)
        .ok()?;
    let _ = space0::<_, winnow::error::ContextError>
        .parse_next(&mut input)
        .ok()?;
    if input.starts_with("Td") {
        Some((x, y, s.len() - input.len() + 2))
    } else {
        None
    }
}
