//! y-prosemirror XmlFragment -> canonical Markdown (the checkpoint path).
//!
//! Output is deterministic (ATX headings, `-` bullets, `**`/`*` marks, fenced code) so the same
//! Yjs state always produces the same bytes and hash. Unknown nodes are listed, never dropped.
use std::collections::BTreeSet;
use yrs::{
    types::{xml::XmlOut, GetString},
    Any, Out, ReadTxn, Text, Xml, XmlElementRef, XmlFragment,
};

#[derive(Debug, Default)]
pub struct Rendered {
    pub markdown: String,
    pub unsupported: BTreeSet<String>,
}

struct Ctx {
    unsupported: BTreeSet<String>,
}

fn attr<T: ReadTxn>(txn: &T, el: &XmlElementRef, k: &str) -> Option<Any> {
    match el.get_attribute(txn, k)? {
        Out::Any(a) => Some(a),
        _ => None,
    }
}

fn attr_str<T: ReadTxn>(txn: &T, el: &XmlElementRef, k: &str) -> Option<String> {
    match attr(txn, el, k)? {
        Any::String(s) => Some(s.to_string()),
        _ => None,
    }
}

fn attr_num<T: ReadTxn>(txn: &T, el: &XmlElementRef, k: &str) -> Option<i64> {
    match attr(txn, el, k)? {
        Any::Number(n) => n.as_i64().or_else(|| n.as_f64().map(|f| f as i64)),
        _ => None,
    }
}

fn attr_bool<T: ReadTxn>(txn: &T, el: &XmlElementRef, k: &str) -> Option<bool> {
    match attr(txn, el, k)? {
        Any::Bool(b) => Some(b),
        _ => None,
    }
}

/// Render each top-level block of the fragment separately (used for block-level diffing).
pub fn render_blocks<T: ReadTxn, F: XmlFragment>(
    txn: &T,
    frag: &F,
) -> (Vec<String>, BTreeSet<String>) {
    let mut ctx = Ctx {
        unsupported: BTreeSet::new(),
    };
    let blocks = blocks_of(txn, frag, &mut ctx);
    (blocks, ctx.unsupported)
}

pub fn render<T: ReadTxn, F: XmlFragment>(txn: &T, frag: &F) -> Rendered {
    let (blocks, unsupported) = render_blocks(txn, frag);
    let mut markdown = blocks.join("\n\n");
    if !markdown.is_empty() {
        markdown.push('\n');
    }
    Rendered {
        markdown,
        unsupported,
    }
}

fn blocks_of<T: ReadTxn, F: XmlFragment>(txn: &T, parent: &F, ctx: &mut Ctx) -> Vec<String> {
    let mut out = vec![];
    for child in parent.children(txn) {
        match child {
            XmlOut::Element(el) => out.push(block(txn, &el, ctx)),
            XmlOut::Text(_) | XmlOut::Fragment(_) => {
                ctx.unsupported
                    .insert("loose text/fragment at block level".into());
            }
        }
    }
    out
}

fn block<T: ReadTxn>(txn: &T, el: &XmlElementRef, ctx: &mut Ctx) -> String {
    match &**el.tag() {
        "paragraph" => inline(txn, el, ctx),
        "heading" => {
            let level = attr_num(txn, el, "level").unwrap_or(1).clamp(1, 6) as usize;
            format!(
                "{} {}",
                "#".repeat(level),
                inline(txn, el, ctx).replace('\n', " ")
            )
        }
        "blockquote" => prefix_lines(&blocks_of(txn, el, ctx).join("\n\n"), "> ", ">"),
        "code_block" => {
            let code: String = el
                .children(txn)
                .filter_map(|c| {
                    if let XmlOut::Text(t) = c {
                        Some(t.get_string(txn))
                    } else {
                        None
                    }
                })
                .collect();
            let lang = attr_str(txn, el, "language").unwrap_or_default();
            let longest = code.split(|c| c != '`').map(str::len).max().unwrap_or(0);
            let fence = "`".repeat(longest.max(2) + 1);
            format!("{fence}{lang}\n{code}\n{fence}")
        }
        "hr" => "---".to_string(),
        "bullet_list" | "ordered_list" => list(txn, el, ctx),
        "table" => table(txn, el, ctx),
        other => {
            ctx.unsupported.insert(other.to_string());
            blocks_of(txn, el, ctx).join("\n\n")
        }
    }
}

fn list<T: ReadTxn>(txn: &T, el: &XmlElementRef, ctx: &mut Ctx) -> String {
    let ordered = &**el.tag() == "ordered_list";
    let mut n = attr_num(txn, el, "order").unwrap_or(1);
    let spread = attr_bool(txn, el, "spread").unwrap_or(false);
    let mut items = vec![];
    for child in el.children(txn) {
        let XmlOut::Element(item) = child else {
            continue;
        };
        if &**item.tag() != "list_item" {
            ctx.unsupported.insert(format!("{} in list", item.tag()));
            continue;
        }
        let loose = attr_bool(txn, &item, "spread").unwrap_or(false);
        let body = blocks_of(txn, &item, ctx).join(if loose { "\n\n" } else { "\n" });
        let mut marker = if ordered {
            format!("{n}. ")
        } else {
            "- ".to_string()
        };
        if let Some(done) = attr_bool(txn, &item, "checked") {
            marker.push_str(if done { "[x] " } else { "[ ] " });
        }
        let indent = " ".repeat(if ordered { format!("{n}. ").len() } else { 2 });
        let mut lines = body.lines();
        let mut text = format!("{marker}{}", lines.next().unwrap_or(""));
        for l in lines {
            text.push('\n');
            if !l.is_empty() {
                text.push_str(&indent);
            }
            text.push_str(l);
        }
        items.push(text);
        n += 1;
    }
    items.join(if spread { "\n\n" } else { "\n" })
}

fn table<T: ReadTxn>(txn: &T, el: &XmlElementRef, ctx: &mut Ctx) -> String {
    let mut rows: Vec<Vec<String>> = vec![];
    let mut aligns: Vec<String> = vec![];
    for (i, child) in el.children(txn).enumerate() {
        let XmlOut::Element(row) = child else {
            continue;
        };
        let mut cells = vec![];
        for c in row.children(txn) {
            let XmlOut::Element(cell) = c else { continue };
            if i == 0 {
                aligns.push(attr_str(txn, &cell, "alignment").unwrap_or_default());
            }
            cells.push(blocks_of(txn, &cell, ctx).join(" ").replace('\n', " "));
        }
        rows.push(cells);
    }
    if rows.is_empty() {
        return String::new();
    }
    let line = |cells: &[String]| format!("| {} |", cells.join(" | "));
    let sep: Vec<String> = aligns
        .iter()
        .map(|a| match a.as_str() {
            "center" => ":---:".to_string(),
            "right" => "---:".to_string(),
            _ => "---".to_string(),
        })
        .collect();
    let mut out = vec![line(&rows[0]), line(&sep)];
    out.extend(rows[1..].iter().map(|r| line(r)));
    out.join("\n")
}

fn prefix_lines(s: &str, prefix: &str, empty: &str) -> String {
    s.lines()
        .map(|l| {
            if l.is_empty() {
                empty.to_string()
            } else {
                format!("{prefix}{l}")
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[derive(Clone, PartialEq, Debug)]
struct MarkKey {
    name: &'static str,
    href: String,
    title: String,
}

// Link innermost: a bold phrase containing a link is far more common in prose than a link
// containing partial bold, and this order keeps the outer mark unbroken across link runs.
const ORDER: [&str; 5] = ["strong", "emphasis", "strike_through", "link", "inlineCode"];

struct Chunk {
    text: String,
    marks: Vec<MarkKey>,
}

fn inline<T: ReadTxn>(txn: &T, el: &XmlElementRef, ctx: &mut Ctx) -> String {
    let mut out = String::new();
    for child in el.children(txn) {
        match child {
            XmlOut::Text(t) => out.push_str(&text(txn, &t, ctx)),
            XmlOut::Element(e) => match &**e.tag() {
                "hardbreak" => out.push_str("\\\n"),
                "image" => {
                    let alt = attr_str(txn, &e, "alt").unwrap_or_default();
                    let src = attr_str(txn, &e, "src").unwrap_or_default();
                    let title = attr_str(txn, &e, "title").unwrap_or_default();
                    if title.is_empty() {
                        out.push_str(&format!("![{alt}]({src})"));
                    } else {
                        out.push_str(&format!("![{alt}]({src} \"{title}\")"));
                    }
                }
                other => {
                    ctx.unsupported.insert(other.to_string());
                }
            },
            XmlOut::Fragment(_) => {}
        }
    }
    out
}

fn mark_keys(attrs: &Option<Box<yrs::types::Attrs>>, ctx: &mut Ctx) -> Vec<MarkKey> {
    let mut keys = vec![];
    for (k, v) in attrs.iter().flat_map(|a| a.iter()) {
        let base = k.split("--").next().unwrap_or(k);
        let Some(name) = ORDER.iter().find(|n| **n == base) else {
            if base != "ychange" {
                ctx.unsupported.insert(format!("mark {base}"));
            }
            continue;
        };
        let get = |f: &str| match v {
            Any::Map(m) => match m.get(f) {
                Some(Any::String(s)) => s.to_string(),
                _ => String::new(),
            },
            _ => String::new(),
        };
        keys.push(MarkKey {
            name,
            href: get("href"),
            title: get("title"),
        });
    }
    keys.sort_by_key(|k| ORDER.iter().position(|n| *n == k.name));
    keys
}

fn escape(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        if "\\`*_[]<>|~".contains(c) {
            o.push('\\');
        }
        o.push(c);
    }
    o
}

fn text<T: ReadTxn>(txn: &T, t: &yrs::XmlTextRef, ctx: &mut Ctx) -> String {
    let mut chunks: Vec<Chunk> = vec![];
    for d in t.diff(txn, yrs::types::text::YChange::identity) {
        let Out::Any(Any::String(s)) = d.insert else {
            continue;
        };
        chunks.push(Chunk {
            text: s.to_string(),
            marks: mark_keys(&d.attributes, ctx),
        });
    }
    // CommonMark delimiters cannot touch whitespace on their inner side: openers are held back
    // until real text arrives, and closers are written before any trailing whitespace.
    let mut open: Vec<MarkKey> = vec![];
    let mut pending: Vec<MarkKey> = vec![];
    let mut out = String::new();
    for c in &chunks {
        let common = open
            .iter()
            .zip(&c.marks)
            .take_while(|(a, b)| a == b)
            .count();
        for m in open.drain(common..).rev() {
            if pending.last() == Some(&m) {
                pending.pop();
                continue;
            }
            let kept = out.trim_end().len();
            let ws = out.split_off(kept);
            out.push_str(&close(&m));
            out.push_str(&ws);
        }
        for m in &c.marks[common..] {
            pending.push(m.clone());
            open.push(m.clone());
        }
        let body = if c.marks.iter().any(|m| m.name == "inlineCode") {
            let ticks = "`".repeat(
                c.text
                    .split(|ch| ch != '`')
                    .map(str::len)
                    .max()
                    .unwrap_or(0)
                    + 1,
            );
            format!("{ticks}{}{ticks}", c.text)
        } else {
            escape(&c.text)
        };
        if pending.is_empty() || body.trim().is_empty() {
            out.push_str(&body);
        } else {
            let lead = body.len() - body.trim_start().len();
            out.push_str(&body[..lead]);
            for m in std::mem::take(&mut pending) {
                out.push_str(&opening(&m));
            }
            out.push_str(&body[lead..]);
        }
    }
    for m in open.into_iter().rev() {
        if pending.last() == Some(&m) {
            pending.pop();
            continue;
        }
        let kept = out.trim_end().len();
        let ws = out.split_off(kept);
        out.push_str(&close(&m));
        out.push_str(&ws);
    }
    out
}

fn opening(m: &MarkKey) -> String {
    match m.name {
        "link" => "[".into(),
        "strong" => "**".into(),
        "emphasis" => "*".into(),
        "strike_through" => "~~".into(),
        _ => String::new(),
    }
}

fn close(m: &MarkKey) -> String {
    match m.name {
        "link" if m.title.is_empty() => format!("]({})", m.href),
        "link" => format!("]({} \"{}\")", m.href, m.title),
        _ => opening(m),
    }
}
