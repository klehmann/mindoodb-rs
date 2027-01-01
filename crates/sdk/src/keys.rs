use crate::Result;
use mindoodb_core::app::App;
use std::sync::Arc;

pub use mindoodb_core::app::{KeyVersion, NamedKey};

/// Keys for some people of the tenant. What is written with one, only they can read, not even the administrator. For a
/// whole database, or for single documents with [`Database::create_with_key`](crate::Database::create_with_key).
/// Administrators give them to people; `create_local` and a file need none.
///
/// ```no_run
/// # fn f(team: &mindoodb::Tenant) -> mindoodb::Result<()> {
/// team.keys().create("board", Some("The board"), None, &["Ben Miller/Acme"])?;
/// team.database("decisions").create_with_key("board", &mindoodb::json!({ "title": "New office" }))?;
/// team.sync(&["decisions"])?;
/// # Ok(()) }
/// ```
#[derive(Clone)]
pub struct Keys(pub(crate) Arc<App>);
impl Keys {
    /// Also those that this device does not have, and those that only this device knows of.
    pub fn all(&self) -> Result<Vec<NamedKey>> {
        Ok(self.0.keys()?)
    }
    /// Makes a key for these people and the one at this device. The others get it with the next sync on both sides.
    pub fn create(&self, id: &str, title: Option<&str>, comment: Option<&str>, people: &[&str]) -> Result<()> {
        Ok(self.0.create_key(id, title, comment, people)?)
    }
    /// Makes a key that only this device has. Nobody has to be an administrator for it. Others get it in a file of
    /// `export_keys`, or with `share` from an administrator who has it.
    pub fn create_local(&self, id: &str) -> Result<()> {
        Ok(self.0.create_local_key(id)?)
    }
    /// What is written from now on has a new key, and the old one still opens what is there. If administrators give the
    /// key to people, only administrators can do it, and the people get it with the next `sync`. Otherwise they need a
    /// new file of `export_keys`.
    pub fn renew(&self, id: &str) -> Result<()> {
        Ok(self.0.renew_key(id)?)
    }
    /// Takes a key from this device that no administrator gives to people. Here, what was written with it can only be
    /// read again after `import_keys`, and if nobody else has the key and there is no file, by nobody ever.
    pub fn remove_local(&self, id: &str) -> Result<()> {
        Ok(self.0.remove_local_key(id)?)
    }
    /// The text of a file with these keys in all versions, encrypted with a password: for `import_keys` on another
    /// device, for a backup, and for Haven. Whoever has the file and the password can read what was written with the keys.
    pub fn export_keys(&self, ids: &[&str], password: &str) -> Result<String> {
        Ok(self.0.export_keys(ids, password)?)
    }
    /// Takes a single one of `NamedKey::versions` from this device, as `remove_local` does with all. Not one that
    /// administrators give to people.
    pub fn remove_version(&self, id: &str, version: &str) -> Result<()> {
        Ok(self.0.remove_key_version(id, version)?)
    }
    /// The text of a file with a single one of `NamedKey::versions`, otherwise like `export_keys`.
    pub fn export_version(&self, id: &str, version: &str, password: &str) -> Result<String> {
        Ok(self.0.export_key_version(id, version, password)?)
    }
    /// Takes over the keys from a file of `export_keys` or of Haven and returns their ids. Keys that are here already
    /// stay, so an app can bring its keys along and do this at every start. All or none: a wrong password changes
    /// nothing.
    pub fn import_keys(&self, file: &str, password: &str) -> Result<Vec<String>> {
        Ok(self.0.import_keys(file, password)?)
    }
    /// They can read all that was written with it, also before. Also for a key that was made or imported on this
    /// device.
    pub fn share(&self, id: &str, people: &[&str]) -> Result<()> {
        Ok(self.0.share_key(id, people)?)
    }
    /// Their devices delete the key, and the others get a new one: what is written from then on stays closed even to
    /// somebody who kept a copy of the old one.
    pub fn unshare(&self, id: &str, people: &[&str]) -> Result<()> {
        Ok(self.0.unshare_key(id, people)?)
    }
    /// Administrators do not give it to anybody any more. Whoever has it keeps it, and with it the documents.
    pub fn delete(&self, id: &str) -> Result<()> {
        Ok(self.0.delete_key(id)?)
    }
    /// The key of new documents in a database. None: everybody in the tenant can read them.
    pub fn of_database(&self, database: &str) -> Result<Option<String>> {
        Ok(self.0.database_key(database)?)
    }
    /// From the next sync on, all devices create documents in this database with the key, unless they name another one or
    /// readers. Those that are there stay as they are. It needs limits, see [`Administration::set_access`](crate::Administration::set_access).
    pub fn set_for_database(&self, database: &str, id: Option<&str>) -> Result<()> {
        Ok(self.0.set_database_key(database, id)?)
    }
}
