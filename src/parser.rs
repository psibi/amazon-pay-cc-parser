use winnow::{
    ascii::{digit1, line_ending, multispace0, space1, till_line_ending},
    combinator::{opt, terminated},
    error::{ModalResult, ParserError},
    token::take_while,
    Parser,
};

#[derive(Debug, Clone, PartialEq)]
pub struct Transaction {
    pub date: String,
    pub description: String,
    pub amount: rust_decimal::Decimal,
    pub is_credit: bool,
    pub reward_points: u32,
    pub reference: String,
}

fn date_parser(input: &mut &str) -> ModalResult<String> {
    let d = take_while(2..=2, |c: char| c.is_ascii_digit()).parse_next(input)?;
    '/'.parse_next(input)?;
    let m = take_while(2..=2, |c: char| c.is_ascii_digit()).parse_next(input)?;
    '/'.parse_next(input)?;
    let y = take_while(4..=4, |c: char| c.is_ascii_digit()).parse_next(input)?;
    Ok(format!("{}/{}/{}", d, m, y))
}

fn amount_parser(input: &mut &str) -> ModalResult<(rust_decimal::Decimal, bool)> {
    let raw: &str = till_line_ending.parse_next(input)?;
    let raw = raw.trim();
    let is_credit = raw.ends_with(" CR") || raw.ends_with("CR");
    let cleaned = raw
        .trim_end_matches(" CR")
        .trim_end_matches("CR")
        .trim()
        .replace(',', "");
    let amount: rust_decimal::Decimal = cleaned
        .parse()
        .map_err(|_| winnow::error::ErrMode::from_input(input))?;
    Ok((amount, is_credit))
}

fn single_line_transaction(input: &mut &str) -> ModalResult<Transaction> {
    let date_str = date_parser.parse_next(input)?;
    space1.parse_next(input)?;

    let reference = digit1.map(|s: &str| s.to_string()).parse_next(input)?;
    space1.parse_next(input)?;

    let rest: &str = till_line_ending.parse_next(input)?;
    let rest = rest.trim();

    let parts: Vec<&str> = rest.split_whitespace().collect();
    if parts.len() < 3 {
        return Err(winnow::error::ErrMode::from_input(input));
    }

    // Normalize merged tokens like "IN409.0064%" → "IN" + "409.00" + "64%"
    let mut normalized: Vec<String> = Vec::new();
    for part in &parts {
        if let Some(idx) = part.find("IN") {
            let after_in = &part[idx + 2..];
            if !after_in.is_empty() && after_in.chars().next().is_some_and(|c| c.is_ascii_digit()) {
                let desc_part = &part[..idx + 2];
                if !desc_part.is_empty() {
                    normalized.push(desc_part.to_string());
                }
                // Extract amount: digits, optional comma, dot, exactly 2 decimal digits
                let num_end = after_in
                    .find(|c: char| !c.is_ascii_digit() && c != '.' && c != ',')
                    .unwrap_or(after_in.len());
                let raw_num = &after_in[..num_end];
                let cleaned = raw_num.replace(',', "");
                let num_part = if let Some(dot_pos) = cleaned.find('.') {
                    let int_part = &cleaned[..dot_pos];
                    let frac_part = &cleaned[dot_pos + 1..];
                    let frac2 = if frac_part.len() >= 2 {
                        &frac_part[..2]
                    } else {
                        frac_part
                    };
                    format!("{}.{}", int_part, frac2)
                } else {
                    cleaned
                };
                if !num_part.is_empty() {
                    normalized.push(num_part);
                }
                let suffix: String = after_in[num_end..].to_string();
                if !suffix.is_empty() {
                    normalized.push(suffix);
                }
                continue;
            }
        }
        normalized.push(part.to_string());
    }

    let mut norm_parts: Vec<&str> = normalized.iter().map(|s| s.as_str()).collect();
    if norm_parts.len() < 3 {
        return Err(winnow::error::ErrMode::from_input(input));
    }

    // Strip trailing "%" or "%CR" from amount tokens
    for p in norm_parts.iter_mut() {
        if *p == "%" {
            *p = "";
        } else if p.ends_with('%') && p.len() > 1 {
            *p = &p[..p.len() - 1];
        }
    }
    norm_parts.retain(|p| !p.is_empty());

    // Merge foreign currency pairs like "23.6" + "USD" → "23.6 USD", moved to description area
    let mut merged: Vec<String> = Vec::new();
    let mut foreign_parts: Vec<String> = Vec::new();
    let mut i = 0;
    while i < norm_parts.len() {
        if i + 1 < norm_parts.len()
            && norm_parts[i]
                .replace(',', "")
                .chars()
                .all(|c| c.is_ascii_digit() || c == '.')
            && norm_parts[i]
                .chars()
                .any(|c| c == '.' || c.is_ascii_digit())
            && norm_parts[i + 1].len() == 3
            && norm_parts[i + 1].chars().all(|c| c.is_ascii_uppercase())
            && norm_parts[i + 1] != "CR"
            && norm_parts[i + 1] != "IN"
        {
            foreign_parts.push(norm_parts[i].to_string());
            foreign_parts.push(norm_parts[i + 1].to_string());
            i += 2;
        } else {
            merged.push(norm_parts[i].to_string());
            i += 1;
        }
    }
    let mut norm_parts: Vec<&str> = merged.iter().map(|s| s.as_str()).collect();

    if norm_parts.len() < 3 {
        return Err(winnow::error::ErrMode::from_input(input));
    }

    let last = norm_parts
        .pop()
        .ok_or_else(|| winnow::error::ErrMode::from_input(input))?;
    let (amount_str, reward_str) = if last == "CR" {
        if norm_parts.len() < 2 {
            return Err(winnow::error::ErrMode::from_input(input));
        }
        let amt = norm_parts
            .pop()
            .ok_or_else(|| winnow::error::ErrMode::from_input(input))?;
        let rew = norm_parts
            .pop()
            .ok_or_else(|| winnow::error::ErrMode::from_input(input))?;
        (format!("{} CR", amt), rew.to_string())
    } else {
        let second = norm_parts
            .pop()
            .ok_or_else(|| winnow::error::ErrMode::from_input(input))?;
        // Detect which is amount (decimal) and which is reward (small integer)
        let last_is_reward = last.parse::<u32>().is_ok()
            && second
                .replace(',', "")
                .parse::<rust_decimal::Decimal>()
                .is_ok();
        if last_is_reward {
            (second.to_string(), last.to_string())
        } else {
            (last.to_string(), second.to_string())
        }
    };
    let mut desc_words: Vec<String> = foreign_parts.clone();
    desc_words.extend(norm_parts.iter().map(|s| s.to_string()));
    let description = desc_words.join(" ");

    let is_credit = amount_str.ends_with(" CR") || amount_str.ends_with("CR");
    let cleaned = amount_str
        .trim_end_matches(" CR")
        .trim_end_matches("CR")
        .trim()
        .replace(',', "");
    let amount = cleaned
        .parse()
        .map_err(|_| winnow::error::ErrMode::from_input(input))?;

    let reward_points: u32 = reward_str
        .parse()
        .map_err(|_| winnow::error::ErrMode::from_input(input))?;

    Ok(Transaction {
        date: date_str,
        description: description.to_string(),
        amount,
        is_credit,
        reward_points,
        reference,
    })
}

fn multi_line_transaction(input: &mut &str) -> ModalResult<Transaction> {
    multispace0.parse_next(input)?;

    let date_str = date_parser.parse_next(input)?;
    line_ending.parse_next(input)?;

    let mut reference: Option<String> = None;
    let mut description_parts: Vec<String> = Vec::new();
    let mut reward_points: Option<u32> = None;
    let mut amount_result: Option<(rust_decimal::Decimal, bool)> = None;

    for _iter in 0..10000 {
        multispace0.parse_next(input)?;
        let line: &str = till_line_ending.parse_next(input)?;
        let trimmed = line.trim();

        if trimmed == "#" {
            line_ending.parse_next(input)?;
            continue;
        }
        if trimmed.is_empty() {
            line_ending.parse_next(input)?;
            continue;
        }

        if reference.is_none() {
            // Try to extract reference from start of line: digits followed by
            // space and optional description text
            if let Some(space_pos) = trimmed.find(' ') {
                let first_word = &trimmed[..space_pos];
                if first_word.chars().all(|c| c.is_ascii_digit()) && first_word.len() >= 8 {
                    reference = Some(first_word.to_string());
                    let rest = trimmed[space_pos + 1..].trim();
                    if !rest.is_empty() {
                        description_parts.push(rest.to_string());
                    }
                    line_ending.parse_next(input)?;
                    continue;
                }
            }
            // Pure reference line (all digits)
            if trimmed.chars().all(|c| c.is_ascii_digit()) && trimmed.len() >= 8 {
                reference = Some(trimmed.to_string());
                line_ending.parse_next(input)?;
                continue;
            }
            // No reference found yet — can't proceed
            line_ending.parse_next(input)?;
            continue;
        }

        // We have a reference. Check if this line is reward + amount (termination).
        let parts: Vec<&str> = trimmed.split_whitespace().collect();
        let maybe_terminator = parts.len() >= 2
            && parts[parts.len() - 2].chars().all(|c| c.is_ascii_digit())
            && parts[parts.len() - 1]
                .replace(',', "")
                .chars()
                .all(|c| c.is_ascii_digit() || c == '.');
        if maybe_terminator && description_parts.is_empty() {
            // No description yet — this line must be the description
            description_parts.push(trimmed.to_string());
            line_ending.parse_next(input)?;
            continue;
        }
        if maybe_terminator && !description_parts.is_empty() {
            // This is the reward + amount termination line
            let reward_str = parts[parts.len() - 2];
            let amount_str = parts[parts.len() - 1];
            if let Ok(r) = reward_str.parse::<u32>() {
                reward_points = Some(r);
            }
            let is_credit = amount_str.ends_with("CR");
            let cleaned = amount_str
                .trim_end_matches("CR")
                .trim()
                .replace(',', "");
            if let Ok(a) = cleaned.parse::<rust_decimal::Decimal>() {
                amount_result = Some((a, is_credit));
            }
            line_ending.parse_next(input)?;
            break;
        }

        // Otherwise, it's a description continuation line
        description_parts.push(trimmed.to_string());
        line_ending.parse_next(input)?;
    }

    let reference = reference.ok_or_else(|| winnow::error::ErrMode::from_input(input))?;
    let description = description_parts.join(" ");
    if description.is_empty() {
        return Err(winnow::error::ErrMode::from_input(input));
    }
    let reward_points = reward_points.ok_or_else(|| winnow::error::ErrMode::from_input(input))?;
    let (amount, is_credit) =
        amount_result.ok_or_else(|| winnow::error::ErrMode::from_input(input))?;

    Ok(Transaction {
        date: date_str,
        description,
        amount,
        is_credit,
        reward_points,
        reference,
    })
}

fn skip_line(input: &mut &str) -> ModalResult<()> {
    terminated(till_line_ending, opt(line_ending))
        .void()
        .parse_next(input)
}

fn find_date_offset(s: &str) -> Option<usize> {
    let first_line = s.lines().next()?;
    let bytes = first_line.as_bytes();
    (0..bytes.len().saturating_sub(9)).find(|&i| {
        bytes[i].is_ascii_digit()
            && bytes[i + 1].is_ascii_digit()
            && bytes[i + 2] == b'/'
            && bytes[i + 3].is_ascii_digit()
            && bytes[i + 4].is_ascii_digit()
            && bytes[i + 5] == b'/'
            && bytes[i + 6].is_ascii_digit()
            && bytes[i + 7].is_ascii_digit()
            && bytes[i + 8].is_ascii_digit()
            && bytes[i + 9].is_ascii_digit()
    })
}

fn is_card_number_line(s: &str) -> bool {
    if let Some(line) = s.lines().next() {
        let trimmed = line.trim();
        return trimmed.len() >= 8
            && trimmed.contains("XX")
            && trimmed
                .chars()
                .all(|c| c.is_ascii_digit() || c == 'X' || c == ' ');
    }
    false
}

fn parse_weight_amount(text: &str) -> (rust_decimal::Decimal, bool) {
    let text = text.trim();
    let is_credit = text.ends_with(" CR") || text.ends_with("CR");
    let cleaned = text
        .trim_end_matches(" CR")
        .trim_end_matches("CR")
        .trim()
        .replace(',', "");
    let amount: rust_decimal::Decimal = cleaned.parse().unwrap_or_default();
    (amount, is_credit)
}

fn is_date_ref_line(line: &str) -> bool {
    let t = line.trim();
    let bs = t.as_bytes();
    bs.len() >= 21
        && bs[0].is_ascii_digit()
        && bs[1].is_ascii_digit()
        && bs[2] == b'/'
        && bs[3].is_ascii_digit()
        && bs[4].is_ascii_digit()
        && bs[5] == b'/'
        && bs[6].is_ascii_digit()
        && bs[7].is_ascii_digit()
        && bs[8].is_ascii_digit()
        && bs[9].is_ascii_digit()
        && bs[10] == b' '
        && bs[11].is_ascii_digit()
}

fn extract_credit_summary_transactions(text: &str) -> Vec<Transaction> {
    let cs_pos = match text.find("CREDIT SUMMARY") {
        Some(p) => p,
        None => return Vec::new(),
    };
    let section = &text[cs_pos..];

    let mut dates: Vec<String> = Vec::new();
    let mut references: Vec<String> = Vec::new();
    for line in section.lines() {
        let t = line.trim();
        if is_date_ref_line(t) {
            let parts: Vec<&str> = t.split_whitespace().collect();
            if parts.len() >= 2 {
                dates.push(parts[0].to_string());
                references.push(parts[1].to_string());
            }
        }
    }

    if dates.is_empty() {
        return Vec::new();
    }

    let desc_predicate = |line: &str| {
        let t = line.trim();
        if t.is_empty()
            || t.starts_with("For any query")
            || t.starts_with("IMPORTANT")
            || t.starts_with('#')
            || t.starts_with("T&C")
            || t == "Transaction Details"
        {
            return false;
        }
        if is_date_ref_line(t) {
            return false;
        }
        true
    };

    let mut raw_descriptions: Vec<String> =
        collect_all_column_lines_in_section(section, "Transaction Details", desc_predicate);

    // Collect additional descriptions after "# International Spends" if we have fewer than dates
    let mut intl_rewards: Vec<u32> = Vec::new();
    if raw_descriptions.len() < dates.len() {
        let intl_pos = section.find("# International Spends");
        if let Some(p) = intl_pos {
            let after_intl = &section[p + "# International Spends".len()..];
            let _needed = dates.len() - raw_descriptions.len();
            for line in after_intl.lines() {
                if raw_descriptions.len() >= dates.len() {
                    break;
                }
                let t = line.trim();
                if t.is_empty() {
                    continue;
                }
                // Stop at obvious section boundaries
                if t.starts_with("Intl.#")
                    || t.contains("Amount (in")
                    || t.starts_with("Payment")
                    || t.starts_with("Available")
                {
                    break;
                }
                // Skip known noise
                if t.starts_with("For any query")
                    || t.starts_with("IMPORTANT")
                    || t.starts_with("l ")
                    || t.starts_with('#')
                    || t.starts_with("`")
                {
                    continue;
                }
                if t.chars().all(|c| c.is_ascii_digit()) {
                    continue;
                }
                if is_date_ref_line(t) {
                    continue;
                }
                // Stop when we hit numeric amounts
                let cleaned = t.replace(',', "");
                if cleaned.parse::<f64>().is_ok() {
                    break;
                }
                // Must look like a merchant description: ASCII letters, spaces, digits, common punctuation
                let is_merchant = t.chars().all(|c| {
                    c.is_ascii_alphabetic()
                        || c == ' '
                        || c.is_ascii_digit()
                        || c == '.'
                        || c == '&'
                        || c == '/'
                        || c == '-'
                        || c == ','
                }) && t.chars().any(|c| c.is_ascii_uppercase());
                if !is_merchant {
                    continue;
                }
                // Strip trailing reward digit: "NETFLIX NETFLIX IN 1" -> ("NETFLIX NETFLIX IN", 1)
                if let Some(space_pos) = t.rfind(' ') {
                    let maybe_reward = &t[space_pos + 1..];
                    if maybe_reward.chars().all(|c| c.is_ascii_digit()) {
                        if let Ok(r) = maybe_reward.parse::<u32>() {
                            intl_rewards.push(r);
                            raw_descriptions.push(t[..space_pos].to_string());
                            continue;
                        }
                    }
                }
                raw_descriptions.push(t.to_string());
            }
        }
    }

    // Fallback: no "Transaction Details" header — use lines after "# International Spends"
    let raw_descriptions = if raw_descriptions.is_empty() {
        let intl_pos = section.find("# International Spends");
        match intl_pos {
            Some(p) => {
                let after_intl = &section[p + "# International Spends".len()..];
                let mut lines: Vec<String> = Vec::new();
                for line in after_intl.lines() {
                    let t = line.trim();
                    if t.is_empty() {
                        continue;
                    }
                    if t.starts_with("For any query") || t.starts_with("IMPORTANT") {
                        break;
                    }
                    if t.starts_with('#') {
                        continue;
                    }
                    lines.push(t.to_string());
                }
                lines
            }
            None => raw_descriptions,
        }
    } else {
        raw_descriptions
    };

    // Merge continuation lines (e.g. URL fragments like "HTTPS://WWW.A IN")
    let descriptions = merge_description_continuations(raw_descriptions, dates.len());

    let amount_strs = extract_column_lines(
        section,
        "Intl.#",
        |line| {
            let t = line.trim();
            if t.is_empty() || t == "amount" || t.contains("Amount") || t.contains("Intl.#") {
                return false;
            }
            let cleaned = t.replace(',', "");
            cleaned.parse::<f64>().is_ok()
        },
        dates.len(),
    );

    let mut reward_strs = extract_column_lines(
        section,
        "Reward",
        |line| {
            let t = line.trim();
            if t.is_empty() || t == "Points" || t == "Reward" {
                return false;
            }
            t.chars().all(|c| c.is_ascii_digit())
        },
        dates.len(),
    );

    // Append rewards extracted from international description lines
    for r in intl_rewards {
        reward_strs.push(r.to_string());
    }

    // Fallback: no "Reward" header — find reward points between last description and "Intl.#"
    let reward_strs = if reward_strs.is_empty() && !amount_strs.is_empty() {
        let intl_pos = section.rfind("Intl.#").unwrap_or(section.len());
        let before_intl = &section[..intl_pos];
        let int_lines: Vec<String> = before_intl
            .lines()
            .rev()
            .filter(|l| {
                let t = l.trim();
                !t.is_empty()
                    && t.len() <= 4
                    && t.chars().all(|c| c.is_ascii_digit())
                    && t.parse::<u32>().is_ok()
            })
            .take(dates.len())
            .map(|l| l.trim().to_string())
            .collect();
        int_lines.into_iter().rev().collect()
    } else {
        reward_strs
    };

    let count = dates.len().min(descriptions.len());
    let mut results = Vec::new();
    for i in 0..count {
        let amount = amount_strs
            .get(i)
            .and_then(|a| {
                let cleaned = a.trim().replace(',', "");
                cleaned.parse::<rust_decimal::Decimal>().ok()
            })
            .unwrap_or(rust_decimal::Decimal::ZERO);
        let reward = reward_strs
            .get(i)
            .and_then(|r| r.trim().parse::<u32>().ok())
            .unwrap_or(0);
        results.push(Transaction {
            date: dates[i].clone(),
            reference: references[i].clone(),
            description: descriptions.get(i).cloned().unwrap_or_default(),
            amount,
            is_credit: false,
            reward_points: reward,
        });
    }
    results
}

fn is_description_continuation(s: &str) -> bool {
    let t = s.trim();
    t.starts_with("HTTP") || t.starts_with("WWW") || t.starts_with("//") || t.starts_with("HTTPS")
}

fn merge_description_continuations(lines: Vec<String>, target_count: usize) -> Vec<String> {
    if lines.len() <= target_count {
        return lines;
    }
    let mut merged: Vec<String> = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        let mut combined = lines[i].clone();
        while i + 1 < lines.len() && is_description_continuation(&lines[i + 1]) {
            i += 1;
            combined.push(' ');
            combined.push_str(&lines[i]);
        }
        // Also merge if we still have too many lines and next line doesn't look standalone
        if merged.len() + (lines.len() - i) > target_count
            && i + 1 < lines.len()
            && !lines[i + 1]
                .chars()
                .next()
                .is_some_and(|c| c.is_uppercase())
        {
            i += 1;
            combined.push(' ');
            combined.push_str(&lines[i]);
        }
        merged.push(combined);
        i += 1;
    }
    merged
}

fn collect_all_column_lines_in_section<F>(
    text: &str,
    header_marker: &str,
    predicate: F,
) -> Vec<String>
where
    F: Fn(&str) -> bool,
{
    let pos = match text.find(header_marker) {
        Some(p) => p,
        None => return Vec::new(),
    };
    let after = &text[pos..];
    let mut results: Vec<String> = Vec::new();
    let mut started = false;
    for line in after.lines() {
        if !started {
            if line.trim() == header_marker || line.contains(header_marker) {
                started = true;
            }
            continue;
        }
        if predicate(line) {
            results.push(line.trim().to_string());
        } else if !results.is_empty() && line.trim().is_empty() {
            // Allow one blank line within column data
            continue;
        } else if !results.is_empty() {
            break;
        }
    }
    results
}

fn extract_column_lines<F>(text: &str, header_marker: &str, predicate: F, max: usize) -> Vec<String>
where
    F: Fn(&str) -> bool,
{
    let pos = match text.find(header_marker) {
        Some(p) => p,
        None => return Vec::new(),
    };
    let after = &text[pos..];
    let mut results: Vec<String> = Vec::new();
    let mut started = false;
    for line in after.lines() {
        if !started {
            if line.trim() == header_marker || line.contains(header_marker) {
                started = true;
            }
            continue;
        }
        if results.len() >= max {
            break;
        }
        if predicate(line) {
            results.push(line.trim().to_string());
        }
    }
    results
}

fn is_tabular_date_ref(line: &str) -> bool {
    let t = line.trim();
    if !is_date_ref_line(t) {
        return false;
    }
    let parts: Vec<&str> = t.split_whitespace().collect();
    parts.len() == 2
}

fn extract_international_transactions(text: &str) -> Vec<Transaction> {
    let mut results = Vec::new();
    let mut search_from = 0;

    loop {
        let remaining = &text[search_from..];
        let intl_marker = " International Spends";
        let pos = match remaining.find(intl_marker) {
            Some(p) => p,
            None => break,
        };
        let abs_pos = search_from + pos;

        let before = &text[..abs_pos];
        let date_ref_line = before.lines().rev().find(|line| {
            let t = line.trim();
            let parts: Vec<&str> = t.split_whitespace().collect();
            parts.len() == 2
                && parts[0].len() == 10
                && parts[0].as_bytes().get(2) == Some(&b'/')
                && parts[0].as_bytes().get(5) == Some(&b'/')
                && parts[1].chars().all(|c| c.is_ascii_digit())
        });

        let (date, reference) = match date_ref_line {
            Some(line) => {
                let parts: Vec<&str> = line.split_whitespace().collect();
                (parts[0].to_string(), parts[1].to_string())
            }
            None => {
                search_from = abs_pos + intl_marker.len();
                continue;
            }
        };

        let after = &text[abs_pos..];

        // Skip past the "# International Spends" marker line
        let after = match after.find('\n') {
            Some(n) => &after[n + 1..],
            None => {
                search_from = abs_pos + intl_marker.len();
                continue;
            }
        };

        // International transaction is the LAST entry in the column, not the first.
        // Descriptions are ordered: domestic first, international last.
        let (description, desc_reward) = after
            .find("Transaction Details")
            .and_then(|td_pos| {
                let td_after = &after[td_pos + "Transaction Details".len()..];
                collect_all_column_lines(td_after, |l| {
                    let t = l.trim();
                    if t.is_empty()
                        || t.starts_with("For any query")
                        || t.starts_with("IMPORTANT")
                        || t.starts_with('#')
                    {
                        return false;
                    }
                    true
                })
                .last()
                .map(|s| (s.to_string(), None))
            })
            .or_else(|| {
                // Fallback: no "Transaction Details" — find description lines directly
                let descs: Vec<String> = collect_all_column_lines(after, |l| {
                    let t = l.trim();
                    if t.is_empty()
                        || t.starts_with("For any query")
                        || t.starts_with("IMPORTANT")
                        || t.starts_with('#')
                        || t.starts_with("l ")
                        || t == "Reward"
                        || t.contains("Reward")
                        || t.contains("Intl.#")
                    {
                        return false;
                    }
                    if is_date_ref_line(t) {
                        return false;
                    }
                    // Must look like a merchant description: ASCII letters, spaces, digits
                    t.chars().all(|c| {
                        c.is_ascii_alphabetic()
                            || c == ' '
                            || c.is_ascii_digit()
                            || c == '.'
                            || c == '&'
                    }) && t.chars().any(|c| c.is_ascii_uppercase())
                });
                descs
                    .iter()
                    .rev()
                    .find(|d| d.chars().filter(|c| c.is_ascii_uppercase()).count() >= 3)
                    .map(|d| {
                        // Strip trailing reward digit: "NETFLIX NETFLIX IN 1" -> ("NETFLIX NETFLIX IN", Some(1))
                        if let Some(space_pos) = d.rfind(' ') {
                            let maybe_reward = &d[space_pos + 1..];
                            if maybe_reward.chars().all(|c| c.is_ascii_digit()) {
                                return (
                                    d[..space_pos].to_string(),
                                    maybe_reward.parse::<u32>().ok(),
                                );
                            }
                        }
                        (d.to_string(), None)
                    })
            })
            .unwrap_or_default();
        let reward_points = desc_reward.unwrap_or_else(|| {
            after
                .find("Reward")
                .and_then(|r_pos| {
                    let r_after = &after[r_pos + "Reward".len()..];
                    collect_all_column_lines(r_after, |l| {
                        let t = l.trim();
                        if t.is_empty() || t == "Points" || t == "Reward" {
                            return false;
                        }
                        t.chars().all(|c| c.is_ascii_digit())
                    })
                    .last()
                    .and_then(|s| s.parse::<u32>().ok())
                })
                .or_else(|| {
                    let intl_pos = after.rfind("Intl.#").unwrap_or(after.len());
                    let before_intl = &after[..intl_pos];
                    before_intl
                        .lines()
                        .rev()
                        .find(|l| {
                            let t = l.trim();
                            !t.is_empty() && t.len() <= 4 && t.chars().all(|c| c.is_ascii_digit())
                        })
                        .and_then(|s| s.trim().parse::<u32>().ok())
                })
                .unwrap_or(0)
        });

        let amount = after
            .find("Intl.#")
            .and_then(|a_pos| {
                let a_after = &after[a_pos + "Intl.#".len()..];
                collect_all_column_lines(a_after, |l| {
                    let t = l.trim();
                    if t.is_empty() || t == "amount" || t.contains("Amount") || t.contains("Intl.#")
                    {
                        return false;
                    }
                    let cleaned = t.replace(',', "");
                    cleaned.parse::<f64>().is_ok()
                })
                .last()
                .map(|s| parse_weight_amount(s))
            })
            .unwrap_or((rust_decimal::Decimal::ZERO, false));

        if !description.is_empty() && amount.0 != rust_decimal::Decimal::ZERO {
            results.push(Transaction {
                date,
                description,
                amount: amount.0,
                is_credit: amount.1,
                reward_points,
                reference,
            });
        }

        search_from = abs_pos + intl_marker.len();
    }

    results
}

fn is_hard_boundary(line: &str) -> bool {
    let t = line.trim();
    t.starts_with("For any query")
        || t.starts_with("IMPORTANT")
        || t == "Reward"
        || t == "Transaction Details"
        || t == "Intl.#"
        || t == "Points"
        || t.contains("Amount (in")
        || t.contains("SerNo.")
        || t.contains("MOST IMPORTANT")
}

fn collect_all_column_lines<F>(text: &str, predicate: F) -> Vec<String>
where
    F: Fn(&str) -> bool,
{
    let mut results: Vec<String> = Vec::new();
    let mut blank_count = 0;
    for line in text.lines() {
        let t = line.trim();
        if is_hard_boundary(line) {
            if results.is_empty() {
                continue;
            }
            break;
        }
        if t.is_empty() {
            blank_count += 1;
            if blank_count >= 3 && !results.is_empty() {
                break;
            }
            continue;
        }
        blank_count = 0;
        if predicate(line) {
            results.push(t.to_string());
        }
    }
    results
}

pub fn parse_transactions(text: &str) -> Vec<Transaction> {
    let mut transactions = Vec::new();

    let intl_txns = extract_international_transactions(text);
    for t in &intl_txns {
        if !transactions
            .iter()
            .any(|existing: &Transaction| existing.reference == t.reference)
        {
            transactions.push(t.clone());
        }
    }

    let cs_txns = extract_credit_summary_transactions(text);
    for t in &cs_txns {
        if !transactions
            .iter()
            .any(|existing: &Transaction| existing.reference == t.reference)
        {
            transactions.push(t.clone());
        }
    }

    let mut input = text;
    for _main_iter in 0..50000 {
        let remaining = input.trim_start();
        if remaining.is_empty() {
            break;
        }
        input = remaining;

        if is_card_number_line(input) {
            skip_line(&mut input).ok();
            continue;
        }

        let first_line = input.lines().next().unwrap_or("");
        if first_line.trim() == "#" {
            skip_line(&mut input).ok();
            continue;
        }

        if let Some(offset) = find_date_offset(input) {
            if offset > 0 {
                input = &input[offset..];
            }

            let mut peek_input = input;
            if let Ok(t) = single_line_transaction.parse_next(&mut peek_input) {
                if !transactions
                    .iter()
                    .any(|existing: &Transaction| existing.reference == t.reference)
                {
                    transactions.push(t);
                }
                input = peek_input;
                continue;
            }

            if is_tabular_date_ref(input.lines().next().unwrap_or("")) {
                skip_line(&mut input).ok();
                continue;
            }

            let mut peek_input = input;
            if let Ok(t) = multi_line_transaction.parse_next(&mut peek_input) {
                if !transactions
                    .iter()
                    .any(|existing: &Transaction| existing.reference == t.reference)
                {
                    transactions.push(t);
                }
                input = peek_input;
                continue;
            }

            // Fallback: description/reward/amount split across lines.
            // Merge current line with next 1-3 non-date lines and retry
            // single-line parsing.
            let mut lines = input.lines();
            let base_line = lines.next().unwrap_or("");
            let mut merged = base_line.to_string();
            let mut consumed_count = 1;
            for line in lines.by_ref().take(3) {
                let trimmed = line.trim();
                if trimmed.is_empty()
                    || find_date_offset(trimmed).is_some()
                    || trimmed == "#"
                {
                    break;
                }
                merged.push(' ');
                merged.push_str(trimmed);
                consumed_count += 1;
            }
            if consumed_count > 1 {
                let mut merged_peek = merged.as_str();
                if let Ok(t) = single_line_transaction.parse_next(&mut merged_peek)
                {
                    if !transactions
                        .iter()
                        .any(|existing: &Transaction| existing.reference
                            == t.reference)
                    {
                        transactions.push(t);
                    }
                    // Advance input past all consumed lines
                    let mut chars = 0;
                    for (i, line) in input.lines().enumerate() {
                        if i >= consumed_count {
                            break;
                        }
                        chars += line.len();
                        // Add newline length (1 for \n, or line ending length)
                        if i < consumed_count - 1 {
                            chars += 1; // assume \n
                        }
                    }
                    input = &input[chars..];
                    continue;
                }
            }
        }

        if skip_line(&mut input).is_err() {
            break;
        }
    }

    transactions
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_pdftotext_section_four_transactions() {
        let text = "\
SPENDS OVERVIEW                                        Date                           SerNo.              Transaction Details                                            Reward           Intl.#        Amount (in`)
                                                                                                                                                                                                 Points         amount

                                                                              4315XXXXXXXX1234
                                                                              20/10/2024              10117000001                WWW AMAZON IN MUMBAI IN                                            3                                           322.00

                                                 25%                          23/10/2024              10133000002                PhiCom*COFFEE SHOP MUMBAI IN                                       2                                           263.00
         34%                                                                  25/10/2024              10140000003                UPI Payment Received                                               0                         11,187.80 CR

                                                                              11/11/2024              10234000004                STREAMING SERVICE IN                                               1                                           199.00
                                                                          #
                                                                              ";
        let transactions = parse_transactions(text);
        assert_eq!(
            transactions.len(),
            4,
            "Expected 4 transactions, got {}: {:?}",
            transactions.len(),
            transactions
        );
        assert_eq!(transactions[3].description, "STREAMING SERVICE IN");
        assert_eq!(transactions[3].amount, rust_decimal::Decimal::new(19900, 2));
        assert!(!transactions[3].is_credit);
    }

    #[test]
    fn test_credit_summary_tabular_format() {
        let text = "\
SPENDS OVERVIEW

            4315XXXXXXXX1234
26/11/2024 10305000001 UPI Payment Received 0 784.00 CR
 International Spends

CREDIT SUMMARY

Credit Limit (Including cash) Available Credit (Including cash)

`3,00,000.00

Date SerNo.


26/11/2024 10312000002
11/12/2024 10391000003
#


`2,50,000.00

Transaction Details


GROCERY STORE MUMBAI IN
STREAMING SERVICE IN


For any query, you may write to us on help@example.com or call us at 1800 000 0000.
IMPORTANT MESSAGES
l Safe Banking Tips -

Reward
Points


31
1

Intl.# Amount (in`)
amount


3,160.25
199.00


MOST IMPORTANT TERMS
";
        let transactions = parse_transactions(text);
        assert_eq!(
            transactions.len(),
            3,
            "Expected 3 transactions, got {}: {:?}",
            transactions.len(),
            transactions
        );

        let upi = transactions
            .iter()
            .find(|t| t.reference == "10305000001")
            .expect("test data: UPI transaction");
        assert_eq!(upi.description, "UPI Payment Received");
        assert_eq!(upi.amount, rust_decimal::Decimal::new(78400, 2));
        assert!(upi.is_credit);
        assert_eq!(upi.reward_points, 0);

        let grocery = transactions
            .iter()
            .find(|t| t.reference == "10312000002")
            .expect("test data: grocery transaction");
        assert_eq!(grocery.description, "GROCERY STORE MUMBAI IN");
        assert_eq!(grocery.amount, rust_decimal::Decimal::new(316025, 2));
        assert!(!grocery.is_credit);
        assert_eq!(grocery.reward_points, 31);

        let streaming = transactions
            .iter()
            .find(|t| t.reference == "10391000003")
            .expect("test data: streaming transaction");
        assert_eq!(streaming.description, "STREAMING SERVICE IN");
        assert_eq!(streaming.amount, rust_decimal::Decimal::new(19900, 2));
        assert!(!streaming.is_credit);
        assert_eq!(streaming.reward_points, 1);
    }
}
