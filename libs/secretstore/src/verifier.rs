//! `keyd`'s password accounts: the Argon2id verifiers logins are checked
//! against (docs/security-model.md section 3, docs/accounts-plan.md U1).
//!
//! The table and its rules live here so they are host-tested: which database
//! verifiers `keyd` accepts (only [`kdf::Params::INTERACTIVE`] with a
//! [`SALT_LEN`] salt, since the arena can check nothing else), that a wrong
//! password or an unknown user never verifies (an unknown user still pays a
//! derivation, so timing does not tell who exists), and that provisioning
//! replaces and restoring puts back. `keyd` adds the entropy for salts, the
//! transport and who may ask.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use lazyos_crypto::kdf;

/// Password accounts the table holds: every account the database may.
pub(crate) const MAX_ACCOUNTS: usize = accountdb::MAX_USERS;
/// Salt bytes for a password verifier.
pub const SALT_LEN: usize = 16;

/// Why an account operation was refused.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum AccountError {
    /// An empty user, or a verifier this table cannot check against.
    Invalid,
    /// [`MAX_ACCOUNTS`] accounts are held already.
    Full,
    /// The derivation failed (the arena could not run).
    Kdf,
}

/// One password account: username, salt and Argon2id verifier, scrubbed when
/// dropped.
pub(crate) struct Account {
    pub(crate) user: String,
    pub(crate) salt: [u8; SALT_LEN],
    pub(crate) verifier: [u8; kdf::VERIFIER_LEN],
}

impl Account {
    pub(crate) fn scrub(&mut self) {
        for byte in self.salt.iter_mut().chain(self.verifier.iter_mut()) {
            // SAFETY: `byte` is a valid, aligned, exclusive reference.
            unsafe { core::ptr::write_volatile(byte, 0) };
        }
    }
}

impl Drop for Account {
    fn drop(&mut self) {
        self.scrub();
    }
}

/// The accounts `keyd` verifies logins against.
#[derive(Default)]
pub struct Accounts {
    accounts: Vec<Account>,
}

impl Accounts {
    pub fn new() -> Accounts {
        Accounts::default()
    }

    /// Accounts held.
    pub fn len(&self) -> usize {
        self.accounts.len()
    }

    pub fn is_empty(&self) -> bool {
        self.accounts.is_empty()
    }

    /// Load the verifiers from the account database's text, all or nothing:
    /// a verifier this table cannot check against refuses the whole file, so
    /// a damaged database never leaves some accounts verifiable and others
    /// silently not. Accounts without a password (`!`) are skipped. Returns
    /// how many loaded, or the `reason=` text.
    pub fn load_db(&mut self, bytes: &[u8]) -> Result<usize, String> {
        let db = accountdb::parse(bytes).map_err(|error| error.to_string())?;
        let mut loaded = Vec::new();
        for user in db.users {
            let Some(secret) = user.secret else {
                continue;
            };
            loaded.push(account_of(&user.name, &secret)?);
        }
        if loaded.len() > MAX_ACCOUNTS {
            return Err(format!("rows={} max={MAX_ACCOUNTS}", loaded.len()));
        }
        let count = loaded.len();
        self.accounts = loaded;
        Ok(count)
    }

    /// Install (or replace) `user`'s verifier: Argon2id of `secret` over
    /// `salt` (fresh from the caller's entropy pool) in `arena`, which must
    /// be built for [`kdf::Params::INTERACTIVE`]. Returns the verifier in the
    /// account database's form.
    pub fn provision(
        &mut self,
        arena: &mut kdf::Arena,
        user: &str,
        secret: &str,
        salt: [u8; SALT_LEN],
    ) -> Result<String, AccountError> {
        if user.is_empty() {
            return Err(AccountError::Invalid);
        }
        let known = self
            .accounts
            .iter()
            .position(|account| account.user == user);
        if known.is_none() && self.accounts.len() >= MAX_ACCOUNTS {
            return Err(AccountError::Full);
        }
        let mut verifier = [0u8; kdf::VERIFIER_LEN];
        arena
            .derive(secret.as_bytes(), &salt, &mut verifier)
            .map_err(|_| AccountError::Kdf)?;
        let account = Account {
            user: String::from(user),
            salt,
            verifier,
        };
        match known {
            Some(index) => self.accounts[index] = account,
            None => self.accounts.push(account),
        }
        let params = kdf::Params::INTERACTIVE;
        let stored = accountdb::Verifier {
            cost: accountdb::Cost {
                m_kib: params.m_cost_kib,
                t: params.t_cost,
                p: params.p_cost,
            },
            salt: salt.to_vec(),
            hash: verifier,
        };
        Ok(stored.to_text())
    }

    /// Whether `secret` is `user`'s password. An unknown user is checked
    /// against a dummy verifier, so it costs the same derivation and timing
    /// does not tell who exists.
    pub fn verify(&self, arena: &mut kdf::Arena, user: &str, secret: &str) -> bool {
        let found = self.accounts.iter().find(|account| account.user == user);
        let (salt, verifier) = found
            .map(|account| (account.salt, account.verifier))
            .unwrap_or(([0u8; SALT_LEN], [0u8; kdf::VERIFIER_LEN]));
        let mut candidate = [0u8; kdf::VERIFIER_LEN];
        let derived = arena
            .derive(secret.as_bytes(), &salt, &mut candidate)
            .is_ok();
        let matches = derived && constant_time_eq(&candidate, &verifier) && found.is_some();
        for byte in candidate.iter_mut() {
            // SAFETY: `byte` is a valid, aligned, exclusive reference.
            unsafe { core::ptr::write_volatile(byte, 0) };
        }
        matches
    }

    /// Put back `user`'s verifier as the database stores it (an undone
    /// provision). A verifier this table could not check against is refused.
    pub fn restore(&mut self, user: &str, text: &str) -> Result<(), AccountError> {
        let verifier = accountdb::Verifier::parse(text).ok_or(AccountError::Invalid)?;
        let account = account_of(user, &verifier).map_err(|_| AccountError::Invalid)?;
        match self.accounts.iter().position(|known| known.user == user) {
            Some(index) => self.accounts[index] = account,
            None if self.accounts.len() < MAX_ACCOUNTS => self.accounts.push(account),
            None => return Err(AccountError::Full),
        }
        Ok(())
    }

    /// Drop `user`'s account, if any (`Forget`: the account was deleted).
    pub fn forget(&mut self, user: &str) {
        self.accounts.retain(|account| account.user != user);
    }
}

/// `user`'s account from a database verifier, or the `reason=` text when
/// the table could not check against it (another cost than the arena's,
/// another salt length).
pub(crate) fn account_of(user: &str, secret: &accountdb::Verifier) -> Result<Account, String> {
    let params = kdf::Params::INTERACTIVE;
    let cost = (secret.cost.m_kib, secret.cost.t, secret.cost.p);
    if cost != (params.m_cost_kib, params.t_cost, params.p_cost) {
        return Err(format!("cost user={user}"));
    }
    let salt: [u8; SALT_LEN] = secret
        .salt
        .as_slice()
        .try_into()
        .map_err(|_| format!("salt user={user}"))?;
    Ok(Account {
        user: String::from(user),
        salt,
        verifier: secret.hash,
    })
}

/// Constant-time byte comparison for verifiers and secrets (no early exit).
pub fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut diff = 0u8;
    for (a, b) in left.iter().zip(right) {
        diff |= a ^ b;
    }
    core::hint::black_box(diff) == 0
}
