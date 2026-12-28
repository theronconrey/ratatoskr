//! Each account's contacts: the addresses its owner has chosen to keep to
//! hand, with a name for each. A contact need not have an account here: it
//! is an address, as a participant is.

use rusqlite::params;

use crate::{Result, Store, StoreError, normalize_address, now};

/// The most contacts one account can keep.
pub const MAX_CONTACTS: usize = 2000;

/// The longest address a contact can have, in bytes: the longest an email
/// address can be.
pub const MAX_CONTACT_ADDRESS_BYTES: usize = 254;

/// The longest name a contact can be given, in bytes.
pub const MAX_CONTACT_NAME_BYTES: usize = 120;

/// One of an account's contacts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Contact {
    pub address: String,
    /// The name the owner gave them, which may be empty.
    pub name: String,
    /// When they were added, in seconds since 1970.
    pub added_at: i64,
}

impl Store {
    fn require_account(&self, address: &str) -> Result<String> {
        let address = normalize_address(address)?;
        match self.account(&address)? {
            Some(account) => Ok(account.address),
            None => Err(StoreError::UnknownAccount(address)),
        }
    }

    /// Adds `address` to the contacts of the account `owner`, under `name`,
    /// or gives a contact who is already there that name. Returns whether
    /// the contact is new.
    pub fn add_contact(&self, owner: &str, address: &str, name: &str) -> Result<bool> {
        let owner = self.require_account(owner)?;
        let address = normalize_address(address)?;
        if address.len() > MAX_CONTACT_ADDRESS_BYTES {
            return Err(StoreError::ContactAddressTooLong(MAX_CONTACT_ADDRESS_BYTES));
        }
        let name = name.trim();
        if name.len() > MAX_CONTACT_NAME_BYTES || name.chars().any(char::is_control) {
            return Err(StoreError::InvalidContactName(name.to_owned()));
        }
        let tx = self.conn.unchecked_transaction()?;
        let renamed = tx.execute(
            "UPDATE contact SET name = ?3 WHERE owner = ?1 AND address = ?2",
            params![owner, address, name],
        )?;
        if renamed == 0 {
            let held: i64 = tx.query_row(
                "SELECT COUNT(*) FROM contact WHERE owner = ?1",
                params![owner],
                |row| row.get(0),
            )?;
            if usize::try_from(held).unwrap_or(usize::MAX) >= MAX_CONTACTS {
                return Err(StoreError::TooManyContacts(MAX_CONTACTS));
            }
            tx.execute(
                "INSERT INTO contact (owner, address, name, added_at) VALUES (?1, ?2, ?3, ?4)",
                params![owner, address, name, now()],
            )?;
        }
        tx.commit()?;
        Ok(renamed == 0)
    }

    /// The contacts of the account `owner`, in order of name and then
    /// address, with those who have no name last.
    pub fn contacts(&self, owner: &str) -> Result<Vec<Contact>> {
        let owner = self.require_account(owner)?;
        let mut query = self.conn.prepare(
            "SELECT address, name, added_at FROM contact WHERE owner = ?1
             ORDER BY name = '', name COLLATE NOCASE, address",
        )?;
        let rows = query.query_map(params![owner], |row| {
            Ok(Contact {
                address: row.get(0)?,
                name: row.get(1)?,
                added_at: row.get(2)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<Contact>>>()?)
    }

    /// Removes `address` from the contacts of the account `owner`. Returns
    /// whether they were there.
    pub fn remove_contact(&self, owner: &str, address: &str) -> Result<bool> {
        let owner = self.require_account(owner)?;
        let address = normalize_address(address)?;
        let removed = self.conn.execute(
            "DELETE FROM contact WHERE owner = ?1 AND address = ?2",
            params![owner, address],
        )?;
        Ok(removed > 0)
    }
}
