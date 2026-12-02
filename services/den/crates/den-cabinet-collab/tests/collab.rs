//! `CollabDoc` and protocol behavior: merge, Bear-style replacement, retention, sync handshake.
use den_cabinet_collab::{
    protocol::{self, Frame},
    CollabDoc, CollabError,
};

fn contains(haystack: &[u8], needle: &str) -> bool {
    haystack
        .windows(needle.len())
        .any(|window| window == needle.as_bytes())
}

fn replica_of(doc: &CollabDoc) -> CollabDoc {
    CollabDoc::restore([doc.snapshot().as_slice()]).expect("snapshot restores")
}

#[test]
fn replacing_with_equal_markdown_produces_no_update() {
    let doc = CollabDoc::new();
    assert!(doc.replace_markdown("alpha\n\nbeta\n").update.is_some());
    assert!(doc.replace_markdown("alpha\n\nbeta\n").update.is_none());
}

#[test]
fn replacement_keeps_concurrent_edits_in_untouched_blocks() {
    let server = CollabDoc::new();
    let _ = server.replace_markdown("alpha\n\nbeta\n\ngamma\n");
    let human = replica_of(&server);

    // A Bear rewrites the first block while a human concurrently rewrites the last.
    let bear = server
        .replace_markdown("alpha EDITED\n\nbeta\n\ngamma\n")
        .update
        .expect("bear update");
    let human_update = human
        .replace_markdown("alpha\n\nbeta\n\ngamma (human)\n")
        .update
        .expect("human update");

    server.apply_update(&human_update).expect("merge human");
    human.apply_update(&bear).expect("merge bear");

    let expected = "alpha EDITED\n\nbeta\n\ngamma (human)\n";
    assert_eq!(server.render().markdown, expected);
    assert_eq!(human.render().markdown, expected);
    assert_eq!(server.snapshot().len(), human.snapshot().len());
}

#[test]
fn applying_updates_is_idempotent_and_order_independent() {
    let source = CollabDoc::new();
    let first = source
        .replace_markdown("one\n\ntwo\n")
        .update
        .expect("first");
    let second = source
        .replace_markdown("one\n\ntwo\n\nthree\n")
        .update
        .expect("second");

    let forward = CollabDoc::new();
    forward.apply_update(&first).expect("first");
    forward.apply_update(&second).expect("second");
    forward.apply_update(&second).expect("duplicate");

    let reversed = CollabDoc::new();
    reversed.apply_update(&second).expect("second");
    reversed.apply_update(&first).expect("first");

    assert_eq!(forward.render().markdown, "one\n\ntwo\n\nthree\n");
    assert_eq!(forward.render().markdown, reversed.render().markdown);
}

#[test]
fn deleted_text_survives_in_the_update_log_but_not_in_a_compacted_snapshot() {
    let doc = CollabDoc::new();
    let seeded = doc
        .replace_markdown("keep this\n\nSECRET-ERASE-ME\n")
        .update
        .expect("seed");
    let deleted = doc.replace_markdown("keep this\n").update.expect("delete");

    // The stored log still holds the removed text...
    assert!(contains(&seeded, "SECRET-ERASE-ME"));
    let from_log = CollabDoc::restore([seeded.as_slice(), deleted.as_slice()]).expect("restore");
    assert_eq!(from_log.render().markdown, "keep this\n");
    // ...a compacted snapshot rebuilt from the live state does not.
    assert!(!contains(&doc.snapshot(), "SECRET-ERASE-ME"));
}

#[test]
fn sync_handshake_converges_two_replicas() {
    let server = CollabDoc::new();
    let _ = server.replace_markdown("from the server\n");
    let client = CollabDoc::new();
    let _ = client.replace_markdown("from the client\n");

    // Each side sends its state vector; the other answers with whatever that vector lacks.
    let Frame::SyncStep1(server_sv) =
        protocol::decode(&protocol::sync_step1(&server)).expect("decode")
    else {
        panic!("expected step 1");
    };
    let Frame::SyncStep1(client_sv) =
        protocol::decode(&protocol::sync_step1(&client)).expect("decode")
    else {
        panic!("expected step 1");
    };
    let Frame::SyncStep2(for_client) =
        protocol::decode(&protocol::sync_step2(&server, &client_sv).expect("step 2"))
            .expect("decode")
    else {
        panic!("expected step 2");
    };
    let Frame::SyncStep2(for_server) =
        protocol::decode(&protocol::sync_step2(&client, &server_sv).expect("step 2"))
            .expect("decode")
    else {
        panic!("expected step 2");
    };
    client.apply_update(&for_client).expect("client applies");
    server.apply_update(&for_server).expect("server applies");

    assert_eq!(server.render().markdown, client.render().markdown);
    assert!(server.render().markdown.contains("from the server"));
    assert!(server.render().markdown.contains("from the client"));
}

#[test]
fn only_updates_count_as_writes() {
    let doc = CollabDoc::new();
    let update = doc.replace_markdown("x\n").update.expect("update");
    assert!(protocol::decode(&protocol::update_frame(update))
        .expect("decode")
        .is_write());
    assert!(!protocol::decode(&protocol::sync_step1(&doc))
        .expect("decode")
        .is_write());
}

#[test]
fn garbage_is_rejected_without_panicking() {
    let doc = CollabDoc::new();
    assert!(matches!(
        doc.apply_update(&[0xff, 0xff, 0xff]),
        Err(CollabError::MalformedUpdate(_))
    ));
    assert!(matches!(
        doc.diff_since(&[0xff, 0xff, 0xff]),
        Err(CollabError::MalformedStateVector(_))
    ));
    assert!(protocol::decode(&[0xff, 0xff]).is_err());
}

#[test]
fn an_up_to_date_peers_step2_is_recognized_as_empty() {
    let doc = CollabDoc::new();
    let _ = doc.replace_markdown("hello\n");
    let nothing = doc.diff_since(&doc.state_vector()).expect("diff");
    assert_eq!(CollabDoc::is_empty_update(&nothing), Ok(true));
    assert_eq!(CollabDoc::is_empty_update(&doc.snapshot()), Ok(false));
    assert!(CollabDoc::is_empty_update(&[0xff, 0xff]).is_err());
}
