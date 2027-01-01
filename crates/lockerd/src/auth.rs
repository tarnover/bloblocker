use blob_crypto as c;
use blob_ipc::{Error, Result};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::sync::Mutex;
use subtle::ConstantTimeEq;
#[derive(Clone, Serialize, Deserialize, Debug)]
pub struct Scope {
    pub pattern: String,
    pub perms: String,
}
impl Scope {
    pub fn parse(s: &str) -> Result<Self> {
        let (p, perms) = s
            .rsplit_once(':')
            .ok_or_else(|| Error::invalid("Scope must be pattern:rwd"))?;
        if perms.is_empty() || perms.chars().any(|c| !"rwd".contains(c)) {
            return Err(Error::invalid("Invalid permissions"));
        }
        if p != "**" {
            let base = p
                .strip_suffix("/**")
                .or_else(|| p.strip_suffix("/*"))
                .unwrap_or(p);
            blob_core::namespace_valid(base)?;
        }
        Ok(Self {
            pattern: p.into(),
            perms: perms.into(),
        })
    }
    pub fn allows(&self, ns: &str, op: char) -> bool {
        if !self.perms.contains(op) {
            return false;
        }
        if self.pattern == "**" {
            return true;
        }
        if let Some(prefix) = self.pattern.strip_suffix("/**") {
            return ns == prefix || ns.strip_prefix(prefix).is_some_and(|s| s.starts_with('/'));
        }
        if let Some(prefix) = self.pattern.strip_suffix("/*") {
            return ns
                .strip_prefix(prefix)
                .and_then(|s| s.strip_prefix('/'))
                .is_some_and(|s| !s.is_empty() && !s.contains('/'));
        }
        self.pattern == ns
    }
}
#[derive(Clone)]
pub struct Identity {
    pub id: String,
    pub name: String,
    pub scopes: Vec<Scope>,
    pub admin: bool,
}
impl Identity {
    pub fn allows(&self, ns: &str, op: char) -> bool {
        self.admin || self.scopes.iter().any(|s| s.allows(ns, op))
    }
    pub fn require(&self, ns: &str, op: char) -> Result<()> {
        if self.allows(ns, op) {
            Ok(())
        } else {
            Err(Error::new(
                "forbidden",
                "Token does not permit this operation",
            ))
        }
    }
    pub fn require_admin(&self) -> Result<()> {
        if self.admin {
            Ok(())
        } else {
            Err(Error::new("forbidden", "Admin token required"))
        }
    }
}
pub struct Tokens {
    db: Mutex<Connection>,
    rotation: Mutex<()>,
}
fn random_text(n: usize) -> Result<String> {
    const SET: &[u8] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";
    let mut s = String::new();
    while s.len() < n {
        let b = c::random::<32>(&mut c::OsEntropy).map_err(|_| Error::internal())?;
        for x in b {
            if x < 248 && s.len() < n {
                s.push(SET[(x % 62) as usize] as char)
            }
        }
    }
    Ok(s)
}
impl Tokens {
    pub fn open(path: &std::path::Path) -> Result<Self> {
        let db = Connection::open(path).map_err(|_| Error::internal())?;
        db.busy_timeout(std::time::Duration::from_secs(5))
            .map_err(|_| Error::internal())?;
        db.execute_batch("CREATE TABLE IF NOT EXISTS tokens(id TEXT PRIMARY KEY,name TEXT NOT NULL,hash BLOB NOT NULL,scopes TEXT NOT NULL,admin INTEGER NOT NULL DEFAULT 0,created_at TEXT NOT NULL,expires_at TEXT,revoked_at TEXT,last_used_at TEXT); CREATE UNIQUE INDEX IF NOT EXISTS live_name ON tokens(name) WHERE revoked_at IS NULL;").map_err(|_|Error::internal())?;
        Ok(Self {
            db: Mutex::new(db),
            rotation: Mutex::new(()),
        })
    }
    pub fn create(
        &self,
        name: &str,
        scopes: Vec<Scope>,
        expiry: Option<&str>,
        admin: bool,
    ) -> Result<(String, Identity)> {
        if name.is_empty() || name.len() > 128 || name.chars().any(char::is_control) {
            return Err(Error::invalid("Invalid token name"));
        }
        let expiry = blob_core::expires(expiry)?;
        let id = random_text(8)?;
        let secret = zeroize::Zeroizing::new(random_text(32)?);
        let hash = c::hash(secret.as_bytes());
        let scopes_json = serde_json::to_string(&scopes).map_err(|_| Error::internal())?;
        self.db.lock().map_err(|_|Error::internal())?.execute("INSERT INTO tokens(id,name,hash,scopes,admin,created_at,expires_at) VALUES (?,?,?,?,?,?,?)",params![id,name,hash,scopes_json,admin,blob_core::now(),expiry]).map_err(|_|Error::invalid("An active token already has that name"))?;
        Ok((
            format!("blob_at_{id}_{}", secret.as_str()),
            Identity {
                id,
                name: name.into(),
                scopes,
                admin,
            },
        ))
    }
    /// Publish a valid replacement before revoking the old credential. On a
    /// crash between those steps startup completes revocation from the saved token.
    pub fn rotate_admin(&self, persist: impl FnOnce(&str) -> Result<()>) -> Result<()> {
        let _rotation = self.rotation.lock().map_err(|_| Error::internal())?;
        let name = format!("admin-{}", random_text(16)?);
        let (raw, _) = self.create(&name, vec![Scope::parse("**:rwd")?], None, true)?;
        let raw = zeroize::Zeroizing::new(raw);
        // Failure can be ambiguous: publication may have completed before fsync
        // failed. Keep both credentials valid; startup reconciles the saved one.
        persist(&raw)?;
        self.finalize_admin(&raw)
    }
    pub fn finalize_admin(&self, token: &str) -> Result<()> {
        let identity = self.authenticate(token)?;
        identity.require_admin()?;
        let mut db = self.db.lock().map_err(|_| Error::internal())?;
        let tx = db.transaction().map_err(|_| Error::internal())?;
        tx.execute(
            "UPDATE tokens SET revoked_at=? WHERE admin=1 AND id<>? AND revoked_at IS NULL",
            params![blob_core::now(), identity.id],
        )
        .map_err(|_| Error::internal())?;
        tx.execute("UPDATE tokens SET name='admin' WHERE id=?", [&identity.id])
            .map_err(|_| Error::internal())?;
        tx.commit().map_err(|_| Error::internal())
    }
    pub fn authenticate(&self, token: &str) -> Result<Identity> {
        let denied = || Error::new("forbidden", "Invalid, expired or revoked token");
        let s = token.strip_prefix("blob_at_").ok_or_else(denied)?;
        let (id, secret) = s.split_once('_').ok_or_else(denied)?;
        if id.len() != 8 || secret.len() != 32 {
            return Err(denied());
        }
        let db = self.db.lock().map_err(|_| Error::internal())?;
        type Row = (
            String,
            Vec<u8>,
            String,
            bool,
            Option<String>,
            Option<String>,
        );
        let row: Option<Row> = db
            .query_row(
                "SELECT name,hash,scopes,admin,expires_at,revoked_at FROM tokens WHERE id=?",
                [id],
                |r| {
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        r.get(3)?,
                        r.get(4)?,
                        r.get(5)?,
                    ))
                },
            )
            .optional()
            .map_err(|_| Error::internal())?;
        let Some((name, hash, scopes, admin, expiry, revoked)) = row else {
            return Err(denied());
        };
        let actual = c::hash(secret.as_bytes());
        if !bool::from(hash.as_slice().ct_eq(&actual))
            || revoked.is_some()
            || expiry.is_some_and(|e| e <= blob_core::now())
        {
            return Err(denied());
        }
        db.execute(
            "UPDATE tokens SET last_used_at=? WHERE id=?",
            params![blob_core::now(), id],
        )
        .map_err(|_| Error::internal())?;
        Ok(Identity {
            id: id.into(),
            name,
            scopes: serde_json::from_str(&scopes).map_err(|_| Error::internal())?,
            admin,
        })
    }
    /// The ID and name of an expired or revoked token, if its secret matches.
    pub fn former(&self, token: &str) -> Result<Option<(String, String)>> {
        let Some((id, secret)) = token
            .strip_prefix("blob_at_")
            .and_then(|s| s.split_once('_'))
        else {
            return Ok(None);
        };
        let row: Option<(String, Vec<u8>)> = self
            .db
            .lock()
            .map_err(|_| Error::internal())?
            .query_row("SELECT name,hash FROM tokens WHERE id=?", [id], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .optional()
            .map_err(|_| Error::internal())?;
        Ok(row.and_then(|(name, hash)| {
            let actual = c::hash(secret.as_bytes());
            bool::from(hash.as_slice().ct_eq(&actual)).then(|| (id.into(), name))
        }))
    }
    pub fn valid(&self, id: &str) -> Result<bool> {
        let db = self.db.lock().map_err(|_| Error::internal())?;
        let valid:i64=db.query_row("SELECT COUNT(*) FROM tokens WHERE id=? AND revoked_at IS NULL AND (expires_at IS NULL OR expires_at>?)",params![id,blob_core::now()],|r|r.get(0)).map_err(|_|Error::internal())?;
        Ok(valid == 1)
    }
    pub fn list(&self) -> Result<serde_json::Value> {
        let db = self.db.lock().map_err(|_| Error::internal())?;
        let mut stmt=db.prepare("SELECT id,name,scopes,created_at,expires_at,revoked_at,last_used_at FROM tokens ORDER BY created_at").map_err(|_|Error::internal())?;
        let rows=stmt.query_map([],|r|Ok(serde_json::json!({"id":r.get::<_,String>(0)?,"name":r.get::<_,String>(1)?,"scopes":serde_json::from_str::<serde_json::Value>(&r.get::<_,String>(2)?).unwrap_or_default(),"created_at":r.get::<_,String>(3)?,"expires_at":r.get::<_,Option<String>>(4)?,"revoked_at":r.get::<_,Option<String>>(5)?,"last_used_at":r.get::<_,Option<String>>(6)?}))).map_err(|_|Error::internal())?;
        Ok(
            serde_json::json!({"tokens":rows.collect::<std::result::Result<Vec<_>,_>>().map_err(|_|Error::internal())?}),
        )
    }
    pub fn revoke(&self, name: &str) -> Result<()> {
        let n=self.db.lock().map_err(|_|Error::internal())?.execute("UPDATE tokens SET revoked_at=? WHERE (name=? OR id=?) AND admin=0 AND revoked_at IS NULL",params![blob_core::now(),name,name]).map_err(|_|Error::internal())?;
        if n == 0 {
            return Err(Error::new("not_found", "No revocable token found"));
        }
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn scope_matrix() {
        let patterns = [
            (
                "projects/**:r",
                vec![
                    ("projects", true),
                    ("projects/a", true),
                    ("projects/a/b", true),
                    ("projects2/a", false),
                    ("memory", false),
                ],
            ),
            (
                "projects/*:rw",
                vec![
                    ("projects", false),
                    ("projects/a", true),
                    ("projects/a/b", false),
                    ("projects2/a", false),
                    ("checkpoints", false),
                ],
            ),
            (
                "checkpoints:w",
                vec![
                    ("checkpoints", true),
                    ("checkpoints/a", false),
                    ("projects", false),
                    ("memory", false),
                    ("temporary", false),
                ],
            ),
            (
                "**:rwd",
                vec![
                    ("projects", true),
                    ("projects/a", true),
                    ("memory", true),
                    ("checkpoints", true),
                    ("temporary", true),
                ],
            ),
        ];
        for (p, cases) in patterns {
            let s = Scope::parse(p).unwrap();
            for (ns, matches) in cases {
                for op in ['r', 'w', 'd'] {
                    assert_eq!(
                        s.allows(ns, op),
                        matches && s.perms.contains(op),
                        "{p} {ns} {op}"
                    );
                }
            }
        }
    }
    #[test]
    fn only_a_matching_secret_identifies_a_rejected_token() {
        let tokens = Tokens::open(std::path::Path::new(":memory:")).unwrap();
        let (raw, who) = tokens.create("reviewer", vec![], None, false).unwrap();
        tokens.revoke("reviewer").unwrap();
        assert!(tokens.authenticate(&raw).is_err());
        let former = tokens.former(&raw).unwrap();
        assert_eq!(former, Some((who.id.clone(), "reviewer".into())));
        let guess = format!("blob_at_{}_{}", who.id, "x".repeat(32));
        for token in [guess.as_str(), "", "blob_at_", "secret"] {
            assert_eq!(tokens.former(token).unwrap(), None);
        }
    }
    #[test]
    fn admin_rotation_preserves_access_on_failure_and_revokes_old_sessions() {
        let tokens = Tokens::open(std::path::Path::new(":memory:")).unwrap();
        let (old, old_id) = tokens.create("admin", vec![], None, true).unwrap();
        assert!(tokens.rotate_admin(|_| Err(Error::internal())).is_err());
        assert!(tokens.authenticate(&old).is_ok());
        let mut uncertain = String::new();
        assert!(
            tokens
                .rotate_admin(|raw| {
                    uncertain = raw.into();
                    Err(Error::internal())
                })
                .is_err()
        );
        assert!(tokens.authenticate(&old).is_ok());
        assert!(tokens.authenticate(&uncertain).is_ok());
        tokens.finalize_admin(&old).unwrap();
        assert!(tokens.authenticate(&uncertain).is_err());
        let mut saved = String::new();
        tokens
            .rotate_admin(|raw| {
                saved = raw.into();
                Ok(())
            })
            .unwrap();
        assert!(tokens.authenticate(&old).is_err());
        assert!(!tokens.valid(&old_id.id).unwrap());
        assert!(tokens.authenticate(&saved).unwrap().admin);
        // Restart reconciliation is idempotent, including a partially published rotation.
        let (replacement, _) = tokens.create("pending-admin", vec![], None, true).unwrap();
        tokens.finalize_admin(&replacement).unwrap();
        tokens.finalize_admin(&replacement).unwrap();
        assert!(tokens.authenticate(&saved).is_err());
        assert!(tokens.authenticate(&replacement).is_ok());
        let (agent, _) = tokens.create("agent", vec![], None, false).unwrap();
        assert!(tokens.finalize_admin(&agent).is_err());
        assert!(tokens.authenticate(&replacement).is_ok());
    }
    #[test]
    fn revoked() {
        let t = Tokens::open(std::path::Path::new(":memory:")).unwrap();
        let (raw, id) = t
            .create("agent", vec![Scope::parse("**:rw").unwrap()], None, false)
            .unwrap();
        assert_eq!(t.authenticate(&raw).unwrap().name, "agent");
        t.revoke("agent").unwrap();
        assert!(!t.valid(&id.id).unwrap());
        assert!(t.authenticate(&raw).is_err());
    }
}
