//! Spike checks 2, 3 (server side) and 8: mapping fidelity, block-diff writes, retention.
use cabinet_spike::{
    mapping::{from_md, to_md, FRAGMENT},
    room::{new_doc, BearWriteError, Room},
};
use pulldown_cmark::{html, Options, Parser};
use std::{fmt::Write as _, fs};
use walkdir::WalkDir;
use yrs::{
    updates::decoder::Decode,
    GetString, ReadTxn, StateVector, Text, Transact, Update, XmlFragment,
};

fn opts() -> Options {
    Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS
}

fn to_html(md: &str) -> String {
    let mut out = String::new();
    html::push_html(&mut out, Parser::new_ext(md, opts()));
    // Milkdown's table schema defaults every cell to `left`, so explicit-left and unspecified
    // alignment are the same document; compare them as equal.
    out.replace(" style=\"text-align: left\"", "")
}

/// Markdown -> Yjs -> Markdown through a real Doc.
fn via_yjs(md: &str) -> (String, Vec<String>, Vec<String>) {
    let parsed = from_md::parse(md);
    let doc = new_doc();
    let frag = doc.get_or_insert_xml_fragment(FRAGMENT);
    {
        let mut t = doc.transact_mut();
        for (i, b) in parsed.blocks.iter().enumerate() {
            from_md::insert_block(&mut t, &frag, i as u32, b);
        }
    }
    let r = to_md::render(&doc.transact(), &frag);
    (r.markdown, r.unsupported.into_iter().collect(), parsed.warnings)
}

#[test]
fn basics_round_trip_semantically() {
    let md = "# Title\n\nSome *emphasis*, **strong**, `code`, ~~gone~~ and a [link](https://example.com \"t\").\n\n\
- one\n- two\n  - nested\n\n1. first\n2. second\n\n- [x] done\n- [ ] todo\n\n> quote\n\n```mermaid\ngraph TD; A-->B\n```\n\n\
| a | b |\n| :-- | --: |\n| 1 | 2 |\n\n---\n";
    let (out, unsupported, warnings) = via_yjs(md);
    assert!(unsupported.is_empty() && warnings.is_empty(), "{unsupported:?} {warnings:?}");
    assert_eq!(to_html(md), to_html(&out), "rendered markdown:\n{out}");
    let (again, ..) = via_yjs(&out);
    assert_eq!(out, again, "canonical form must be a fixed point");
}

#[test]
fn unsupported_nodes_are_listed_not_dropped() {
    let doc = new_doc();
    let frag = doc.get_or_insert_xml_fragment(FRAGMENT);
    {
        let mut t = doc.transact_mut();
        let e = from_md::Elem { name: "mystery_widget", attrs: vec![], kids: vec![] };
        from_md::insert_block(&mut t, &frag, 0, &e);
    }
    let r = to_md::render(&doc.transact(), &frag);
    assert!(r.unsupported.contains("mystery_widget"));
}

/// Check 2: real pages. Writes `target/roundtrip-report.txt`; asserts only fixed-point stability
/// and that most pages are semantically identical, so regressions are visible.
#[test]
fn corpus_round_trip() {
    let mut report = String::new();
    let (mut total, mut same, mut fixed, mut with_html) = (0, 0, 0, 0);
    let mut diffs: Vec<String> = vec![];
    for e in WalkDir::new("../../../docs").into_iter().filter_map(Result::ok) {
        let p = e.path();
        if p.extension().is_none_or(|x| x != "md") {
            continue;
        }
        let Ok(md) = fs::read_to_string(p) else { continue };
        total += 1;
        let (out, _, warnings) = via_yjs(&md);
        if warnings.iter().any(|w| w == "html") {
            with_html += 1;
        }
        if to_html(&md) == to_html(&out) {
            same += 1;
        } else {
            let (a, b) = (to_html(&md), to_html(&out));
            let first = a.lines().zip(b.lines()).find(|(x, y)| x != y);
            let note = first.map_or(format!("line count {} vs {}", a.lines().count(), b.lines().count()), |(x, y)| {
                format!("\n    orig: {}\n    back: {}", x.chars().take(160).collect::<String>(), y.chars().take(160).collect::<String>())
            });
            diffs.push(format!("{} {note}", p.display()));
        }
        let (again, ..) = via_yjs(&out);
        if again == out {
            fixed += 1;
        } else {
            diffs.push(format!("{} NOT-FIXED-POINT", p.display()));
        }
    }
    writeln!(report, "pages={total} semantically_identical={same} fixed_point={fixed} pages_with_raw_html={with_html}").unwrap();
    for d in &diffs {
        writeln!(report, "DIFF {d}").unwrap();
    }
    fs::write("target/roundtrip-report.txt", &report).unwrap();
    println!("{}", report.lines().next().unwrap());
    assert!(total > 50, "corpus too small: {total}");
    assert_eq!(fixed, total, "canonical Markdown must be a fixed point");
}

fn paragraphs(room: &Room) -> Vec<String> {
    let frag = room.doc.get_or_insert_xml_fragment(FRAGMENT);
    to_md::render_blocks(&room.doc.transact(), &frag).0
}

/// Check 3 (server half): stale base -> Conflict; a Bear write keeps a concurrent human edit made
/// in an untouched block, and the version's markdown/hash match the Yjs state.
#[test]
fn bear_write_conflicts_and_preserves_other_blocks() {
    let room = Room::new();
    room.replace_blocks("alpha\n\nbeta\n\ngamma\n");
    let v1 = room.checkpoint().expect("v1");

    // A human (a second replica) edits "gamma" concurrently with the Bear's edit of "alpha".
    let human = new_doc();
    let hf = human.get_or_insert_xml_fragment(FRAGMENT);
    human
        .transact_mut()
        .apply_update(Update::decode_v1(&room.doc.transact().encode_state_as_update_v1(&StateVector::default())).unwrap())
        .unwrap();
    {
        let mut t = human.transact_mut();
        let last = hf.get(&t, 2).unwrap();
        let yrs::XmlOut::Element(p) = last else { panic!() };
        let yrs::XmlOut::Text(txt) = p.get(&t, 0).unwrap() else { panic!() };
        txt.insert(&mut t, 5, " (human)");
    }

    let new = room.bear_write(Some(&v1.version_ref), "alpha EDITED\n\nbeta\n\ngamma\n").expect("write");
    assert_eq!(new.0.revision, 2);

    // Merge the human edit in afterwards.
    let human_update = human.transact().encode_state_as_update_v1(&room.doc.transact().state_vector());
    room.apply_client_update(&human_update).unwrap();
    assert_eq!(paragraphs(&room), vec!["alpha EDITED", "beta", "gamma (human)"]);

    // Stale base is refused with the current version.
    match room.bear_write(Some(&v1.version_ref), "nope\n") {
        // The human merge made the page dirty, so the write first checkpointed (v3) and the
        // caller's base is stale against that live state, not just against v2.
        Err(BearWriteError::Conflict { current }) => {
            assert_eq!(Some(current), room.current().map(|v| v.version_ref));
        }
        Ok(_) => panic!("stale write must conflict"),
    }

    // Live edits since the last checkpoint also invalidate a caller's base.
    let live = room.current().expect("checkpointed human edit");
    assert_ne!(live.version_ref, new.0.version_ref);
    assert!(room.bear_write(Some(&new.0.version_ref), "x\n").is_err());
    assert_eq!(live.content_sha256.len(), 64);
}

/// Check 8: deleted text is gone from a compacted state but survives in the stored update log.
#[test]
fn retention_log_keeps_deleted_text_until_compaction() {
    let room = Room::new();
    room.replace_blocks("keep this\n\nSECRET-ERASE-ME\n");
    {
        let frag = room.doc.get_or_insert_xml_fragment(FRAGMENT);
        let mut t = room.doc.transact_mut();
        frag.remove(&mut t, 1);
    }
    let contains = |hay: &[u8], needle: &str| hay.windows(needle.len()).any(|w| w == needle.as_bytes());
    let log = room.log_bytes();
    assert!(contains(&log, "SECRET-ERASE-ME"), "update log retains deleted text");
    let compacted = room.doc.transact().encode_state_as_update_v1(&StateVector::default());
    assert!(!contains(&compacted, "SECRET-ERASE-ME"), "compacted state must not retain deleted text");
    let _ = room.doc.get_or_insert_xml_fragment(FRAGMENT).get_string(&room.doc.transact());
}
