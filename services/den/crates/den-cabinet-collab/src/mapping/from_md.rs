//! Markdown -> y-prosemirror XmlFragment (the Bear-write / seed path).
//!
//! pulldown-cmark events are folded into a tiny tree ([`Elem`]) shaped like Milkdown's schema, then
//! inserted into a Yjs fragment. Unsupported constructs are reported in [`Parsed::warnings`].
use pulldown_cmark::{Alignment, CodeBlockKind, Event, Options, Parser, Tag, TagEnd};
use std::{collections::HashMap, sync::Arc};
use yrs::{
    Any, Text, TransactionMut, Xml, XmlElementPrelim, XmlElementRef, XmlFragment, XmlTextPrelim,
};

#[derive(Debug, Clone, PartialEq)]
pub enum Val {
    Str(String),
    Num(f64),
    Bool(bool),
}

#[derive(Debug, Clone)]
pub struct Elem {
    pub name: &'static str,
    pub attrs: Vec<(&'static str, Val)>,
    pub kids: Vec<Kid>,
}

#[derive(Debug, Clone)]
pub enum Kid {
    Elem(Elem),
    Text(Vec<Run>),
}

#[derive(Debug, Clone)]
pub struct Run {
    pub text: String,
    pub marks: Vec<Mark>,
}

/// A Milkdown mark with its attrs (link: href/title).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mark {
    pub name: &'static str,
    pub attrs: Vec<(&'static str, Option<String>)>,
}

#[derive(Debug, Default)]
pub struct Parsed {
    pub blocks: Vec<Elem>,
    pub warnings: Vec<String>,
}

struct Frame {
    elem: Elem,
    implicit: bool,
}

struct Builder {
    stack: Vec<Frame>,
    marks: Vec<Mark>,
    image: Option<(String, String, String)>,
    aligns: Vec<Alignment>,
    cell_col: usize,
    in_head: bool,
    list_counters: Vec<u64>,
    warnings: Vec<String>,
}

fn elem(name: &'static str) -> Elem {
    Elem {
        name,
        attrs: vec![],
        kids: vec![],
    }
}

impl Builder {
    fn top(&mut self) -> &mut Frame {
        self.stack.last_mut().expect("root frame")
    }

    fn attach(&mut self, e: Elem) {
        self.top().elem.kids.push(Kid::Elem(e));
    }

    fn close_implicit(&mut self) {
        if let Some(frame) = self.stack.pop_if(|f| f.implicit) {
            self.attach(frame.elem);
        }
    }

    fn open(&mut self, e: Elem) {
        self.close_implicit();
        self.stack.push(Frame {
            elem: e,
            implicit: false,
        });
    }

    fn close(&mut self) {
        self.close_implicit();
        let f = self.stack.pop().expect("frame");
        self.attach(f.elem);
    }

    /// Inline content needs a textblock; tight list items and table cells have none in
    /// pulldown-cmark's stream, so open an implicit paragraph.
    fn ensure_textblock(&mut self) {
        let ok = matches!(self.top().elem.name, "paragraph" | "heading" | "code_block");
        if !ok {
            self.stack.push(Frame {
                elem: elem("paragraph"),
                implicit: true,
            });
        }
    }

    fn text(&mut self, s: &str) {
        if let Some((_, _, alt)) = self.image.as_mut() {
            alt.push_str(s);
            return;
        }
        self.ensure_textblock();
        let marks = if self.top().elem.name == "code_block" {
            vec![]
        } else {
            self.marks.clone()
        };
        let kids = &mut self.top().elem.kids;
        match kids.last_mut() {
            Some(Kid::Text(runs)) => runs.push(Run {
                text: s.to_string(),
                marks,
            }),
            _ => kids.push(Kid::Text(vec![Run {
                text: s.to_string(),
                marks,
            }])),
        }
    }

    fn inline_elem(&mut self, e: Elem) {
        self.ensure_textblock();
        self.attach(e);
    }
}

fn s(v: &str) -> Val {
    Val::Str(v.to_string())
}

pub fn parse(md: &str) -> Parsed {
    let opts = Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
    let mut b = Builder {
        stack: vec![Frame {
            elem: elem("doc"),
            implicit: false,
        }],
        marks: vec![],
        image: None,
        aligns: vec![],
        cell_col: 0,
        in_head: false,
        list_counters: vec![],
        warnings: vec![],
    };
    for ev in Parser::new_ext(md, opts) {
        match ev {
            Event::Start(tag) => start(&mut b, tag),
            Event::End(tag) => end(&mut b, tag),
            Event::Text(t) => b.text(&t),
            Event::Code(t) => {
                b.marks.push(Mark {
                    name: "inlineCode",
                    attrs: vec![],
                });
                b.text(&t);
                b.marks.pop();
            }
            Event::SoftBreak => b.text("\n"),
            Event::HardBreak => b.inline_elem(elem("hardbreak")),
            Event::Rule => {
                b.close_implicit();
                b.attach(elem("hr"));
            }
            Event::TaskListMarker(done) => {
                if let Some(f) = b
                    .stack
                    .iter_mut()
                    .rev()
                    .find(|f| f.elem.name == "list_item")
                {
                    f.elem.attrs.push(("checked", Val::Bool(done)));
                }
            }
            Event::Html(h) | Event::InlineHtml(h) => {
                // ponytail: raw HTML is kept as literal text and reported; a real mapper needs a
                // policy (drop, escape, or typed html node).
                b.warnings.push("html".to_string());
                b.text(&h);
            }
            other => b.warnings.push(format!("unsupported event {other:?}")),
        }
    }
    b.close_implicit();
    let root = b.stack.pop().expect("root");
    let blocks =
        root.elem
            .kids
            .into_iter()
            .filter_map(|k| if let Kid::Elem(e) = k { Some(e) } else { None });
    Parsed {
        blocks: blocks.collect(),
        warnings: b.warnings,
    }
}

fn start(b: &mut Builder, tag: Tag) {
    match tag {
        Tag::Paragraph => {
            if let Some(f) = b.stack.last_mut().filter(|f| f.elem.name == "list_item") {
                set_attr(&mut f.elem, "spread", Val::Bool(true));
            }
            b.open(elem("paragraph"));
        }
        Tag::Heading { level, .. } => {
            let mut e = elem("heading");
            e.attrs.push(("level", Val::Num(level as usize as f64)));
            b.open(e);
        }
        Tag::BlockQuote(_) => b.open(elem("blockquote")),
        Tag::CodeBlock(kind) => {
            let mut e = elem("code_block");
            let lang = match kind {
                CodeBlockKind::Fenced(l) => l.split_whitespace().next().unwrap_or("").to_string(),
                CodeBlockKind::Indented => String::new(),
            };
            e.attrs.push(("language", Val::Str(lang)));
            b.open(e);
        }
        Tag::List(first) => {
            let mut e = elem("bullet_list");
            if let Some(n) = first {
                e.name = "ordered_list";
                e.attrs.push(("order", Val::Num(n as f64)));
                b.list_counters.push(n);
            } else {
                b.list_counters.push(0);
            }
            e.attrs.push(("spread", Val::Bool(false)));
            b.open(e);
        }
        Tag::Item => {
            let ordered = b.top().elem.name == "ordered_list";
            let n = b.list_counters.last_mut().expect("list counter");
            let label = if ordered {
                format!("{n}.")
            } else {
                "\u{2022}".to_string()
            };
            if ordered {
                *n += 1;
            }
            let mut e = elem("list_item");
            e.attrs.push(("label", Val::Str(label)));
            e.attrs
                .push(("listType", s(if ordered { "ordered" } else { "bullet" })));
            e.attrs.push(("spread", Val::Bool(false)));
            b.open(e);
        }
        Tag::Table(aligns) => {
            b.aligns = aligns;
            b.open(elem("table"));
        }
        Tag::TableHead => {
            b.in_head = true;
            b.cell_col = 0;
            b.open(elem("table_header_row"));
        }
        Tag::TableRow => {
            b.cell_col = 0;
            b.open(elem("table_row"));
        }
        Tag::TableCell => {
            let a = match b.aligns.get(b.cell_col) {
                Some(Alignment::Left) => Val::Str("left".into()),
                Some(Alignment::Center) => Val::Str("center".into()),
                Some(Alignment::Right) => Val::Str("right".into()),
                _ => Val::Str("left".into()),
            };
            let mut e = elem(if b.in_head {
                "table_header"
            } else {
                "table_cell"
            });
            e.attrs.push(("alignment", a));
            b.open(e);
        }
        Tag::Emphasis => b.marks.push(Mark {
            name: "emphasis",
            attrs: vec![],
        }),
        Tag::Strong => b.marks.push(Mark {
            name: "strong",
            attrs: vec![],
        }),
        Tag::Strikethrough => b.marks.push(Mark {
            name: "strike_through",
            attrs: vec![],
        }),
        Tag::Link {
            dest_url, title, ..
        } => b.marks.push(Mark {
            name: "link",
            attrs: vec![
                ("href", Some(dest_url.to_string())),
                (
                    "title",
                    if title.is_empty() {
                        None
                    } else {
                        Some(title.to_string())
                    },
                ),
            ],
        }),
        Tag::Image {
            dest_url, title, ..
        } => {
            b.image = Some((dest_url.to_string(), title.to_string(), String::new()));
        }
        other => b.warnings.push(format!("unsupported tag {other:?}")),
    }
}

fn set_attr(e: &mut Elem, k: &'static str, v: Val) {
    if let Some(slot) = e.attrs.iter_mut().find(|(n, _)| *n == k) {
        slot.1 = v;
    } else {
        e.attrs.push((k, v));
    }
}

fn end(b: &mut Builder, tag: TagEnd) {
    match tag {
        TagEnd::Paragraph | TagEnd::Heading(_) | TagEnd::BlockQuote(_) | TagEnd::Table => b.close(),
        TagEnd::CodeBlock => {
            if let Some(Kid::Text(runs)) = b.top().elem.kids.last_mut() {
                if let Some(last) = runs.last_mut() {
                    if last.text.ends_with('\n') {
                        last.text.pop();
                    }
                }
            }
            b.close();
        }
        TagEnd::List(_) => {
            b.list_counters.pop();
            b.close_implicit();
            let f = b.stack.last_mut().expect("list frame");
            let spread = f.elem.kids.iter().any(|k| {
                matches!(k, Kid::Elem(i) if i.attrs.iter().any(|(n, v)| *n == "spread" && *v == Val::Bool(true)))
            });
            set_attr(&mut f.elem, "spread", Val::Bool(spread));
            b.close();
        }
        TagEnd::Item | TagEnd::TableRow => b.close(),
        TagEnd::TableHead => {
            b.in_head = false;
            b.close();
        }
        TagEnd::TableCell => {
            b.cell_col += 1;
            b.close();
        }
        TagEnd::Emphasis | TagEnd::Strong | TagEnd::Strikethrough | TagEnd::Link => {
            b.marks.pop();
        }
        TagEnd::Image => {
            if let Some((src, title, alt)) = b.image.take() {
                let mut e = elem("image");
                e.attrs.push(("src", Val::Str(src)));
                e.attrs.push(("alt", Val::Str(alt)));
                e.attrs.push(("title", Val::Str(title)));
                b.inline_elem(e);
            }
        }
        _ => {}
    }
}

fn any_of(m: &Mark) -> Any {
    let mut map: HashMap<String, Any> = HashMap::new();
    for (k, v) in &m.attrs {
        map.insert(
            (*k).to_string(),
            v.as_ref().map_or(Any::Null, |s| Any::from(s.as_str())),
        );
    }
    Any::Map(Arc::new(map))
}

fn fill(txn: &mut TransactionMut, el: &XmlElementRef, e: &Elem) {
    for (k, v) in &e.attrs {
        match v {
            Val::Str(x) => {
                el.insert_attribute(txn, *k, x.as_str());
            }
            Val::Num(x) => {
                el.insert_attribute(txn, *k, *x);
            }
            Val::Bool(x) => {
                el.insert_attribute(txn, *k, *x);
            }
        }
    }
    for kid in &e.kids {
        match kid {
            Kid::Elem(c) => {
                let ch = el.push_back(txn, XmlElementPrelim::empty(c.name));
                fill(txn, &ch, c);
            }
            Kid::Text(runs) => {
                let t = el.push_back(txn, XmlTextPrelim::new(""));
                let mut idx = 0u32;
                for r in runs {
                    if r.text.is_empty() {
                        continue;
                    }
                    let attrs: yrs::types::Attrs = r
                        .marks
                        .iter()
                        .map(|m| (Arc::from(m.name), any_of(m)))
                        .collect();
                    t.insert_with_attributes(txn, idx, &r.text, attrs);
                    idx += r.text.encode_utf16().count() as u32;
                }
            }
        }
    }
}

/// Insert `e` as child `index` of a fragment or element. The doc must use UTF-16 offsets.
pub fn insert_block<F: XmlFragment>(txn: &mut TransactionMut, parent: &F, index: u32, e: &Elem) {
    let el = parent.insert(txn, index, XmlElementPrelim::empty(e.name));
    fill(txn, &el, e);
}
