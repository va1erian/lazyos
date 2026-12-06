//! Password accounts: what `keyd` accepts from the database, and that only
//! the right password of a known user verifies. Security-relevant, so every
//! refusal is checked, at the real cost (the arena `keyd` uses).

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use lazyos_crypto::kdf;

use crate::verifier::{account_of, constant_time_eq, Account, AccountError, Accounts, SALT_LEN};

fn arena() -> kdf::Arena {
    kdf::Arena::new(kdf::Params::INTERACTIVE).expect("arena")
}

fn interactive(salt: Vec<u8>) -> accountdb::Verifier {
    let params = kdf::Params::INTERACTIVE;
    accountdb::Verifier {
        cost: accountdb::Cost {
            m_kib: params.m_cost_kib,
            t: params.t_cost,
            p: params.p_cost,
        },
        salt,
        hash: [0x11; kdf::VERIFIER_LEN],
    }
}

/// A database holding `rows` of (name, uid, verifier text or `!`).
fn db(rows: &[(&str, u32, Option<accountdb::Verifier>)]) -> Vec<u8> {
    let db = accountdb::Db {
        groups: vec![accountdb::Group {
            name: String::from("users"),
            gid: 1000,
        }],
        users: rows
            .iter()
            .map(|(name, uid, secret)| accountdb::User {
                name: String::from(*name),
                uid: *uid,
                gid: 1000,
                home: alloc::format!("/h/{name}"),
                shell: String::from(accountdb::LOGIN_SHELL),
                groups: Vec::new(),
                secret: secret.clone(),
            })
            .collect(),
        next_uid: 1100,
    };
    db.to_text().into_bytes()
}

#[test]
fn the_right_password_verifies_and_nothing_else_does() {
    let mut arena = arena();
    let mut accounts = Accounts::new();
    let stored = accounts
        .provision(&mut arena, "alice", "first", [7; SALT_LEN])
        .unwrap();
    assert!(accountdb::Verifier::parse(&stored).is_some());
    assert!(accounts.verify(&mut arena, "alice", "first"));
    assert!(!accounts.verify(&mut arena, "alice", "First"));
    assert!(!accounts.verify(&mut arena, "alice", ""));
    // An unknown user never verifies, whatever its password, not even the
    // one the dummy verifier would hold.
    assert!(!accounts.verify(&mut arena, "bob", "first"));
    assert!(!accounts.verify(&mut arena, "", ""));
}

#[test]
fn provisioning_replaces_and_restore_puts_back() {
    let mut arena = arena();
    let mut accounts = Accounts::new();
    let first = accounts
        .provision(&mut arena, "alice", "first", [1; SALT_LEN])
        .unwrap();
    accounts
        .provision(&mut arena, "alice", "second", [2; SALT_LEN])
        .unwrap();
    assert_eq!(accounts.len(), 1);
    assert!(!accounts.verify(&mut arena, "alice", "first"));
    assert!(accounts.verify(&mut arena, "alice", "second"));
    accounts.restore("alice", &first).unwrap();
    assert!(accounts.verify(&mut arena, "alice", "first"));
    assert!(!accounts.verify(&mut arena, "alice", "second"));
    accounts.forget("alice");
    assert!(!accounts.verify(&mut arena, "alice", "first"));
    assert!(accounts.is_empty());
    assert_eq!(
        accounts.provision(&mut arena, "", "x", [0; SALT_LEN]),
        Err(AccountError::Invalid)
    );
}

#[test]
fn a_verifier_at_another_cost_or_salt_length_is_refused() {
    assert!(account_of("alice", &interactive(vec![3; SALT_LEN])).is_ok());
    let mut cheaper = interactive(vec![3; SALT_LEN]);
    cheaper.cost.t = 1;
    assert_eq!(
        account_of("alice", &cheaper).err().as_deref(),
        Some("cost user=alice")
    );
    let mut more_lanes = interactive(vec![3; SALT_LEN]);
    more_lanes.cost.p = 4;
    assert!(account_of("alice", &more_lanes).is_err());
    let mut less_memory = interactive(vec![3; SALT_LEN]);
    less_memory.cost.m_kib = 32;
    assert!(account_of("alice", &less_memory).is_err());
    assert_eq!(
        account_of("alice", &interactive(vec![3; 8]))
            .err()
            .as_deref(),
        Some("salt user=alice")
    );
    // Restore applies the same rule, and a malformed text too.
    let mut accounts = Accounts::new();
    assert_eq!(
        accounts.restore("alice", &cheaper.to_text()),
        Err(AccountError::Invalid)
    );
    assert_eq!(
        accounts.restore("alice", "argon2id:1:1:1:00:00"),
        Err(AccountError::Invalid)
    );
    assert!(accounts.is_empty());
}

#[test]
fn the_database_loads_all_or_nothing() {
    let mut accounts = Accounts::new();
    let good = db(&[
        ("alice", 1000, Some(interactive(vec![3; SALT_LEN]))),
        ("locked", 1001, None),
    ]);
    assert_eq!(
        accounts.load_db(&good),
        Ok(1),
        "a locked account is skipped"
    );
    let mut cheaper = interactive(vec![3; SALT_LEN]);
    cheaper.cost.t = 1;
    let bad = db(&[
        ("alice", 1000, Some(interactive(vec![3; SALT_LEN]))),
        ("bob", 1001, Some(cheaper)),
    ]);
    assert_eq!(accounts.load_db(&bad), Err(String::from("cost user=bob")));
    assert_eq!(
        accounts.len(),
        1,
        "a refused file leaves the table as it was"
    );
    assert!(accounts.load_db(b"not a database\0").is_err());
}

#[test]
fn an_account_scrubs_its_salt_and_verifier() {
    let mut account = Account {
        user: String::from("alice"),
        salt: [0xAA; SALT_LEN],
        verifier: [0xBB; kdf::VERIFIER_LEN],
    };
    account.scrub();
    assert_eq!(account.salt, [0u8; SALT_LEN]);
    assert_eq!(account.verifier, [0u8; kdf::VERIFIER_LEN]);
}

#[test]
fn constant_time_eq_compares_whole_slices() {
    assert!(constant_time_eq(b"hello", b"hello"));
    assert!(!constant_time_eq(b"hello", b"world"));
    assert!(!constant_time_eq(b"hello", b"hell"));
    assert!(constant_time_eq(b"", b""));
}
