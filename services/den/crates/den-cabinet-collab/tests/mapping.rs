//! Markdown <-> Yjs fidelity: semantic round trip, canonical fixed point, and a corpus of real
//! repository pages (ADR-0057 spike check 2).
use den_cabinet_collab::{
    mapping::{from_md, to_md, FRAGMENT},
    CollabDoc,
};
use pulldown_cmark::{html, Options, Parser};
use std::{fmt::Write as _, fs};
use walkdir::WalkDir;
use yrs::{Doc, Transact};

fn to_html(markdown: &str) -> String {
    let options =
        Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
    let mut out = String::new();
    html::push_html(&mut out, Parser::new_ext(markdown, options));
    // Milkdown's table schema defaults every cell to `left`, so explicit-left and unspecified
    // alignment are the same document.
    out.replace(" style=\"text-align: left\"", "")
}

/// Markdown -> Yjs -> canonical Markdown.
fn via_yjs(markdown: &str) -> (String, Vec<String>, Vec<String>) {
    let doc = CollabDoc::new();
    let replacement = doc.replace_markdown(markdown);
    let rendered = doc.render();
    (
        rendered.markdown,
        rendered.unsupported.into_iter().collect(),
        replacement.warnings,
    )
}

#[test]
fn basics_round_trip_semantically() {
    let markdown = "# Title\n\nSome *emphasis*, **strong**, `code`, ~~gone~~ and a [link](https://example.com \"t\").\n\n\
- one\n- two\n  - nested\n\n1. first\n2. second\n\n- [x] done\n- [ ] todo\n\n> quote\n\n```mermaid\ngraph TD; A-->B\n```\n\n\
| a | b |\n| :-- | --: |\n| 1 | 2 |\n\n---\n";
    let (out, unsupported, warnings) = via_yjs(markdown);
    assert!(
        unsupported.is_empty() && warnings.is_empty(),
        "{unsupported:?} {warnings:?}"
    );
    assert_eq!(
        to_html(markdown),
        to_html(&out),
        "rendered markdown:\n{out}"
    );
    let (again, ..) = via_yjs(&out);
    assert_eq!(out, again, "canonical form must be a fixed point");
}

#[test]
fn unsupported_nodes_are_listed_not_dropped() {
    let doc = Doc::new();
    let fragment = doc.get_or_insert_xml_fragment(FRAGMENT);
    {
        let mut txn = doc.transact_mut();
        let element = from_md::Elem {
            name: "mystery_widget",
            attrs: vec![],
            kids: vec![],
        };
        from_md::insert_block(&mut txn, &fragment, 0, &element);
    }
    let rendered = to_md::render(&doc.transact(), &fragment);
    assert!(rendered.unsupported.contains("mystery_widget"));
}

#[test]
fn raw_html_is_kept_as_text_with_a_warning() {
    let (out, _, warnings) = via_yjs("before <b>bold</b> after\n");
    assert!(warnings.iter().any(|w| w == "html"), "{warnings:?}");
    assert!(out.contains("bold"), "{out}");
}

/// Real pages from `docs/`. Asserts only canonical-form stability (every page reaches a fixed
/// point after one pass) so regressions are visible; semantic differences are reported to
/// `target/roundtrip-report.txt` and are known ceilings (raw HTML, mark nesting order, front matter).
#[test]
fn corpus_round_trip() {
    let mut report = String::new();
    let (mut total, mut same, mut fixed, mut with_html) = (0, 0, 0, 0);
    let mut diffs: Vec<String> = vec![];
    for entry in WalkDir::new("../../../../docs")
        .into_iter()
        .filter_map(Result::ok)
    {
        let path = entry.path();
        if path.extension().is_none_or(|ext| ext != "md") {
            continue;
        }
        let Ok(markdown) = fs::read_to_string(path) else {
            continue;
        };
        total += 1;
        let (out, _, warnings) = via_yjs(&markdown);
        if warnings.iter().any(|w| w == "html") {
            with_html += 1;
        }
        if to_html(&markdown) == to_html(&out) {
            same += 1;
        } else {
            diffs.push(format!("{} differs semantically", path.display()));
        }
        let (again, ..) = via_yjs(&out);
        if again == out {
            fixed += 1;
        } else {
            diffs.push(format!("{} NOT-FIXED-POINT", path.display()));
        }
    }
    writeln!(
        report,
        "pages={total} semantically_identical={same} fixed_point={fixed} pages_with_raw_html={with_html}"
    )
    .expect("write to String");
    for diff in &diffs {
        writeln!(report, "DIFF {diff}").expect("write to String");
    }
    let _ = fs::create_dir_all("target");
    fs::write("target/roundtrip-report.txt", &report).expect("write report");
    assert!(total > 50, "corpus too small: {total}");
    assert_eq!(fixed, total, "canonical Markdown must be a fixed point");
    assert!(
        same * 100 >= total * 95,
        "semantic fidelity regressed: {same}/{total}"
    );
}
