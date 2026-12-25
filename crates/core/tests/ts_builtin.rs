//! Ported from BuiltinDbInvariants.
use mindoodb_core::builtin::{refuse, username_hash, Write};

const ADMIN: &str = "admin-key";
const ALICE: Write = Write {
    db: "userdirectory",
    op: "",
    doc: "userkey_0123456789abcdef01234567",
    signer: "alice-key",
    root_admin: ADMIN,
    is_admin: false,
    signer_hash: Some("hash-alice"),
    doc_hash: Some("hash-alice"),
    creator_hash: None,
    by_join_server: false,
};
const BOB: Write = Write { signer: "bob-key", signer_hash: Some("hash-bob"), ..ALICE };
const ROOT: Write = Write { signer: ADMIN, signer_hash: None, ..ALICE };

fn why(w: Write, op: &str) -> &'static str {
    refuse(&Write { op, ..w }).unwrap_or("fine")
}

// ts: BuiltinDbInvariants › allows only the admin to write directory
// ts: BuiltinDbInvariants › treats admin PEMs that differ only by whitespace as the same key
#[test]
fn directory() {
    let dir = |w| Write { db: "directory", ..w };
    assert_eq!(why(dir(ROOT), "doc_create"), "fine");
    assert!(why(dir(ALICE), "doc_change").starts_with("Admin-only"));
    // Delegated administrators may not appoint others.
    let delegated = Write { is_admin: true, ..dir(BOB) };
    assert_eq!(why(delegated, "doc_create"), "fine");
    assert!(why(Write { doc: "acl_adminkey_1", ..delegated }, "doc_create").contains("root admin"));
    let pem = "-----BEGIN PUBLIC KEY-----\nMCow\n-----END PUBLIC KEY-----";
    let spaced = "-----BEGIN PUBLIC KEY-----\nMCow\n\n-----END PUBLIC KEY-----\n";
    for db in ["directory", "userdirectory"] {
        assert_eq!(why(Write { db, signer: pem, root_admin: spaced, ..ROOT }, "doc_create"), "fine");
    }
}

// ts: BuiltinDbInvariants › lets the admin create and delete userdirectory documents, but not change them
// ts: BuiltinDbInvariants › lets a person create and change their own userdirectory document
// ts: BuiltinDbInvariants › rejects creating a userdirectory document under someone else's username_hash
// ts: BuiltinDbInvariants › lets the admin change their own userdirectory document, but not someone else's
// ts: BuiltinDbInvariants › rejects a foreign change and a non-admin delete
// ts: BuiltinDbInvariants › names missing hashes separately from a foreign owner
#[test]
fn user_keys() {
    for op in ["doc_create", "doc_delete", "doc_undelete"] {
        assert_eq!(why(Write { doc_hash: None, ..ROOT }, op), "fine");
    }
    assert!(why(ROOT, "doc_change").contains("the admin cannot change"));
    for op in ["doc_create", "doc_change", "doc_snapshot", "doc_undelete"] {
        assert_eq!(why(ALICE, op), "fine");
        assert_ne!(why(BOB, op), "fine");
    }
    let founder = Write { signer: ADMIN, ..ALICE };
    assert_eq!(why(founder, "doc_change"), "fine");
    assert_ne!(why(Write { doc_hash: Some("hash-bob"), ..founder }, "doc_change"), "fine");
    assert!(why(ALICE, "doc_delete").contains("only the admin can delete"));
    assert!(why(Write { doc_hash: None, ..ALICE }, "doc_change").contains("username_hash could not be resolved"));
    assert!(why(Write { signer_hash: None, ..ALICE }, "doc_change").contains("signer is not a granted device"));
    assert!(why(BOB, "doc_change").contains("only the owning person can change"));
    // Two unknown people are not the same one.
    assert_ne!(why(Write { signer_hash: None, doc_hash: None, ..ALICE }, "doc_change"), "fine");
}

// ts: BuiltinDbInvariants › lets any granted device create one and refuses an ungranted signing key
// ts: BuiltinDbInvariants › lets the creating person change and delete, and nobody else
// ts: BuiltinDbInvariants › lets the admin delete but not change a document they cannot even read
// ts: BuiltinDbInvariants › covers peer-device records, which are tenant-readable rather than sealed
// ts: BuiltinDbInvariants › denies a change when the owner cannot be resolved
// ts: BuiltinDbInvariants › does not apply to userkey documents in the same database
#[test]
fn personal_documents() {
    for doc in ["wks_0123456789abcdef01234567", "dev_0123456789abcdef0123456789abcdef"] {
        let of = |w| Write { doc, doc_hash: None, creator_hash: Some("hash-alice"), ..w };
        assert_eq!(why(Write { creator_hash: None, ..of(ALICE) }, "doc_create"), "fine");
        assert!(why(Write { signer_hash: None, ..of(BOB) }, "doc_create").contains("require a granted device"));
        for op in ["doc_change", "doc_snapshot", "doc_delete", "doc_undelete"] {
            assert_eq!(why(of(ALICE), op), "fine");
            assert_ne!(why(of(BOB), op), "fine");
        }
        assert_eq!(why(of(ROOT), "doc_delete"), "fine");
        assert!(why(of(ROOT), "doc_change").contains("the admin cannot change a personal document"));
        assert!(why(Write { creator_hash: None, ..of(ALICE) }, "doc_change").contains("owner could not be resolved"));
        assert_ne!(why(Write { doc: ALICE.doc, ..of(ALICE) }, "doc_change"), "fine");
    }
}

// ts: JoinRequestInvitations › is a builtin database
// ts: JoinRequestInvitations › only the server creates, and only jr_ documents
// ts: JoinRequestInvitations › only admins change and undelete; admins and the server delete
#[test]
fn join_requests() {
    let jr = |w| Write { db: "joinrequests", doc: "jr_1", ..w };
    let server = Write { by_join_server: true, ..jr(BOB) };
    assert_eq!((why(server, "doc_create"), why(server, "doc_delete")), ("fine", "fine"));
    assert_ne!(why(Write { doc: "invite_x", ..server }, "doc_create"), "fine");
    for w in [jr(ROOT), jr(ALICE)] {
        assert_ne!(why(w, "doc_create"), "fine");
    }
    assert_eq!(why(jr(ROOT), "doc_undelete"), "fine");
    for op in ["doc_change", "doc_undelete"] {
        assert_ne!(why(server, op), "fine");
        assert_ne!(why(jr(ALICE), op), "fine");
    }
    assert_eq!((why(jr(ROOT), "doc_change"), why(jr(ROOT), "doc_delete")), ("fine", "fine"));
    assert_ne!(why(jr(ALICE), "doc_delete"), "fine");
}

// ts: BuiltinDbInvariants › reads username_hash from a full Automerge document as well as a change
#[test]
fn hash_from_the_first_entry() {
    use automerge::{transaction::Transactable, AutoCommit, ROOT};
    let mut am = AutoCommit::new();
    am.put(ROOT, "username_hash", "h1").unwrap();
    assert_eq!(username_hash(&am.save()).unwrap().as_deref(), Some("h1"));
    let change = am.get_last_local_change().unwrap().raw_bytes().to_vec();
    assert_eq!(username_hash(&change).unwrap().as_deref(), Some("h1"));
    // Current clients write collaborative text.
    let mut am = AutoCommit::new();
    let text = am.put_object(ROOT, "username_hash", automerge::ObjType::Text).unwrap();
    am.splice_text(&text, 0, 0, "h2").unwrap();
    assert_eq!(username_hash(&am.save()).unwrap().as_deref(), Some("h2"));
    assert_eq!(username_hash(&AutoCommit::new().save()).unwrap(), None);
}

// ts: PublishedSelfGrantKey › is a personal userdirectory document
#[test]
fn published_self_grant_key() {
    assert!(mindoodb_core::builtin::is_personal_doc("sgk_abc"));
    let mine = Write { doc: "sgk_abc", creator_hash: ALICE.signer_hash, ..ALICE };
    assert_eq!(why(mine, "doc_create"), "fine");
}
