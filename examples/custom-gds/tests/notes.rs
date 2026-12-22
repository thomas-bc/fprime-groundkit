//! The test of a plugin on the doubles of `groundkit::core::testing`; docs/plugins.md quotes it.

use custom_gds::{NotesPlugin, NOTE};
use groundkit::core::serde_json::json;
use groundkit::core::testing::{empty_dictionary, FakeGds};
use groundkit::core::NewRecord;

#[tokio::test]
async fn a_note_is_stored() {
    let gds = FakeGds::start(&[&NotesPlugin], empty_dictionary()).await.unwrap();
    let note = NewRecord::new(NOTE, json!({"text": "hello", "author": "me"}));
    gds.context("notes").records.publish(note).await.unwrap();
    let stored = gds.records(&[NOTE]).await;
    assert_eq!(stored[0].body["text"], "hello");
}
