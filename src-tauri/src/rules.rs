mod address;
#[cfg(test)]
mod tests;

use address::Address;
use rusqlite::{
    params,
    types::{FromSql, FromSqlError, FromSqlResult, ToSqlOutput, ValueRef},
    Connection, OptionalExtension, Row, ToSql, TransactionBehavior,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{collections::HashSet, path::Path};
use uuid::Uuid;

// Keep the wire and SQLite representations identical, including after reordering variants.
macro_rules! rule_enum {
    ($name:ident { $($variant:ident => $text:literal),+ }) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
        pub enum $name {
            $(#[serde(rename = $text)] $variant),+
        }

        impl $name {
            fn parse(s: &str) -> Option<Self> {
                match s {
                    $($text => Some(Self::$variant),)+
                    _ => None,
                }
            }
        }

        impl FromSql for $name {
            fn column_result(value: ValueRef<'_>) -> FromSqlResult<Self> {
                Self::parse(value.as_str()?).ok_or(FromSqlError::InvalidType)
            }
        }

        impl ToSql for $name {
            fn to_sql(&self) -> rusqlite::Result<ToSqlOutput<'_>> {
                Ok(match self { $(Self::$variant => $text.into()),+ })
            }
        }
    };
}

rule_enum!(Kind { Suffix => "suffix", Exact => "exact", Ipv4 => "ipv4", Ipv6 => "ipv6" });
rule_enum!(Policy { Direct => "direct", Proxy => "proxy", Reject => "reject" });

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rule {
    pub target: String,
    pub kind: Kind,
    pub policy: Policy,
}

impl Rule {
    fn from_row(row: &Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            target: row.get(0)?,
            kind: row.get(1)?,
            policy: row.get(2)?,
        })
    }
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "lowercase")]
enum Read<'a> {
    Preview {
        host: &'a str,
        exact: bool,
    },
    List {
        query: &'a str,
        kind: &'a str,
        policy: &'a str,
        page: usize,
        #[serde(rename = "pageSize")]
        page_size: usize,
    },
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "lowercase")]
enum Change<'a> {
    Set {
        target: &'a str,
        kind: Kind,
        policy: Policy,
    },
    Remove {
        target: &'a str,
        kind: Kind,
    },
    Undo {
        token: &'a str,
    },
}

pub struct Store {
    db: Connection,
    // Recomputed on startup. Suspended rows are still visible and removable.
    suspended: HashSet<(String, Kind)>,
}

fn db_error(_: rusqlite::Error) -> String {
    "无法读写本机规则库，请检查磁盘空间、权限或文件占用后重试".into()
}

impl Store {
    pub fn open(path: &Path) -> Result<Self, String> {
        let mut db = Connection::open(path).map_err(db_error)?;
        db.execute_batch("PRAGMA trusted_schema = OFF;")
            .map_err(db_error)?;
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(db_error)?;
        let version: i64 = tx
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .map_err(db_error)?;
        match version {
            0 => tx.execute_batch(
                "CREATE TABLE rules (
                    target TEXT NOT NULL CHECK (length(target) BETWEEN 1 AND 253 AND target NOT GLOB '*[^a-z0-9.:-]*'),
                    kind TEXT NOT NULL CHECK (kind IN ('suffix','exact','ipv4','ipv6')),
                    policy TEXT NOT NULL CHECK (policy IN ('direct','proxy','reject')),
                    PRIMARY KEY(target,kind)
                ) WITHOUT ROWID;
                CREATE TABLE undo (
                    id INTEGER PRIMARY KEY CHECK (id=1),
                    token TEXT NOT NULL, target TEXT NOT NULL, kind TEXT NOT NULL, prior TEXT
                );
                CREATE TABLE pending (id INTEGER PRIMARY KEY CHECK (id=1));
                PRAGMA user_version = 1;"
            ).map_err(db_error)?,
            1 => (),
            _ => return Err("本机规则库版本不兼容，请更新助手".into()),
        }
        // A newer public suffix list may invalidate a formerly registrable
        // domain. Also check the one key that could be restored by undo.
        let mut suspended = HashSet::new();
        {
            let mut stmt = tx
                .prepare(
                    "SELECT target,kind FROM rules UNION ALL
                SELECT target,kind FROM undo WHERE prior IS NOT NULL",
                )
                .map_err(db_error)?;
            let keys = stmt
                .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Kind>(1)?)))
                .map_err(db_error)?;
            for key in keys {
                let (target, kind) = key.map_err(db_error)?;
                if !Address::parse(&target, kind == Kind::Exact)
                    .is_ok_and(|a| a.kind == kind && a.target == target && a.host == target)
                {
                    suspended.insert((target, kind));
                }
            }
        }
        let store_has_suspended = suspended.iter().try_fold(false, |found, (name, kind)| {
            lookup(&tx, name, *kind).map(|rule| found || rule.is_some())
        })?;
        if store_has_suspended {
            tx.execute("INSERT OR IGNORE INTO pending VALUES(1)", [])
                .map_err(db_error)?;
        }
        tx.commit().map_err(db_error)?;
        Ok(Self { db, suspended })
    }

    pub fn suspended_target(&self) -> Result<Option<&str>, String> {
        for (name, kind) in &self.suspended {
            if lookup(&self.db, name, *kind)?.is_some() {
                return Ok(Some(name));
            }
        }
        Ok(None)
    }

    pub fn count(&self) -> Result<usize, String> {
        self.db
            .query_row("SELECT count(*) FROM rules", [], |r| r.get(0))
            .map_err(db_error)
    }

    // Keep batch replies positional and small enough for a native message.
    pub fn inspect(&self, host: &str) -> Result<Value, String> {
        let Ok(address) = Address::parse(host, true) else {
            return Ok(Value::Null);
        };
        for (target, kind) in [(address.target, address.kind)]
            .into_iter()
            .chain(address.alternate)
        {
            if !self.suspended.contains(&(target.clone(), kind)) {
                if let Some(rule) = lookup(&self.db, &target, kind)? {
                    return Ok(json!({"policy":rule.policy,"inherited":kind == Kind::Suffix}));
                }
            }
        }
        Ok(json!({"policy":null}))
    }

    pub fn read(&self, message: &Value) -> Result<Value, String> {
        match Read::deserialize(message).map_err(|_| "请检查查询参数")? {
            Read::Preview { host, exact } => {
                let kind = if exact { Kind::Exact } else { Kind::Suffix };
                if self.suspended.contains(&(host.to_owned(), kind)) {
                    if let Some(rule) = lookup(&self.db, host, kind)? {
                        return Ok(json!({"host":host,"target":host,"kind":kind,
                            "rule":rule,"inherited":null,"suspended":true}));
                    }
                }
                let address = Address::parse(host, exact)?;
                let rule = lookup(&self.db, &address.target, address.kind)?;
                let inherited = match &address.alternate {
                    Some((name, kind)) => lookup(&self.db, name, *kind)?,
                    None => None,
                };
                Ok(json!({
                    "host": address.host,
                    "target": address.target,
                    "kind": address.kind,
                    "rule": rule,
                    "inherited": inherited
                }))
            }
            Read::List {
                query,
                kind,
                policy,
                page,
                page_size,
            } => {
                if !matches!(page_size, 20 | 50 | 100)
                    || query.len() > 1024
                    || query.contains('\0')
                    || (!kind.is_empty() && Kind::parse(kind).is_none())
                    || (!policy.is_empty() && Policy::parse(policy).is_none())
                {
                    return Err("请检查分页和筛选条件".into());
                }
                // Literal substring search; wildcard characters carry no SQL meaning.
                let needle = address::search_term(query);
                const FILTER: &str = "FROM rules WHERE instr(target,?1)>0
                    AND (?2='' OR kind=?2) AND (?3='' OR policy=?3)";
                let total: usize = self
                    .db
                    .query_row(
                        &format!("SELECT count(*) {FILTER}"),
                        params![needle, kind, policy],
                        |r| r.get(0),
                    )
                    .map_err(db_error)?;
                let page = page.clamp(1, total.div_ceil(page_size).max(1));
                let select = format!(
                    "SELECT target,kind,policy {FILTER} ORDER BY target,kind LIMIT ?4 OFFSET ?5"
                );
                let mut stmt = self.db.prepare_cached(&select).map_err(db_error)?;
                let items = stmt
                    .query_map(
                        params![needle, kind, policy, page_size, (page - 1) * page_size],
                        Rule::from_row,
                    )
                    .map_err(db_error)?
                    .collect::<rusqlite::Result<Vec<_>>>()
                    .map_err(db_error)?;
                Ok(json!({"items":items,"total":total,"page":page}))
            }
        }
    }

    pub fn change(&mut self, message: &Value) -> Result<Option<String>, String> {
        let action = Change::deserialize(message).map_err(|_| "请检查目标、匹配范围和策略")?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(db_error)?;
        let token = match action {
            Change::Set {
                target,
                kind,
                policy,
            } => edit(&tx, target, kind, Some(policy))?,
            Change::Remove { target, kind } => edit(&tx, target, kind, None)?,
            Change::Undo { token } => {
                let (target, kind, prior): (String, Kind, Option<Policy>) = tx
                    .query_row(
                        "SELECT target,kind,prior FROM undo WHERE token=?1",
                        [token],
                        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                    )
                    .optional()
                    .map_err(db_error)?
                    .ok_or("这次操作已不能撤销，请刷新规则列表")?;
                write(&tx, &target, kind, prior)?;
                tx.execute("DELETE FROM undo", []).map_err(db_error)?;
                None
            }
        };
        // Even an idempotent retry must publish the current snapshot. Commit
        // this marker with the edit so a crash cannot lose an outstanding write.
        tx.execute("INSERT OR IGNORE INTO pending VALUES(1)", [])
            .map_err(db_error)?;
        tx.commit().map_err(db_error)?;
        Ok(token)
    }

    pub fn snapshot(&self) -> Result<Vec<Rule>, String> {
        let mut stmt = self
            .db
            .prepare_cached("SELECT target,kind,policy FROM rules ORDER BY target,kind")
            .map_err(db_error)?;
        let rows = stmt.query_map([], Rule::from_row).map_err(db_error)?;
        let mut rows = rows
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(db_error)?;
        if !self.suspended.is_empty() {
            rows.retain(|r| !self.suspended.contains(&(r.target.clone(), r.kind)));
        }
        Ok(rows)
    }

    pub fn dirty(&self) -> Result<bool, String> {
        self.db
            .query_row("SELECT EXISTS(SELECT 1 FROM pending)", [], |r| r.get(0))
            .map_err(db_error)
    }

    // A setup transaction may commit while its rule distribution fails.
    pub fn mark_dirty(&self) -> Result<(), String> {
        self.db
            .execute("INSERT OR IGNORE INTO pending VALUES(1)", [])
            .map_err(db_error)?;
        Ok(())
    }

    // Called only by the serialized dispatcher, after publishing a full snapshot.
    pub fn mark_clean(&self) -> Result<(), String> {
        self.db
            .execute("DELETE FROM pending", [])
            .map_err(db_error)?;
        Ok(())
    }
}

fn lookup(db: &Connection, target: &str, kind: Kind) -> Result<Option<Rule>, String> {
    db.query_row(
        "SELECT target,kind,policy FROM rules WHERE target=?1 AND kind=?2",
        params![target, kind],
        Rule::from_row,
    )
    .optional()
    .map_err(db_error)
}

fn edit(
    db: &Connection,
    target: &str,
    kind: Kind,
    policy: Option<Policy>,
) -> Result<Option<String>, String> {
    // A stale key is deletable verbatim only. Never reinterpret it as a
    // different registrable domain or allow a new policy on it.
    let target = if policy.is_none() && lookup(db, target, kind)?.is_some() {
        target.to_owned()
    } else {
        let address = Address::parse(target, kind == Kind::Exact)?;
        if address.kind != kind || address.host != address.target {
            return Err("目标与匹配范围不一致，请重新预览".into());
        }
        address.target
    };
    let prior = lookup(db, &target, kind)?.map(|r| r.policy);
    if policy == prior {
        return Ok(None);
    }
    write(db, &target, kind, policy)?;
    let token = Uuid::new_v4().to_string();
    db.execute(
        "INSERT OR REPLACE INTO undo(id,token,target,kind,prior) VALUES(1,?1,?2,?3,?4)",
        params![token, target, kind, prior],
    )
    .map_err(db_error)?;
    Ok(Some(token))
}

fn write(db: &Connection, target: &str, kind: Kind, policy: Option<Policy>) -> Result<(), String> {
    if let Some(policy) = policy {
        db.execute(
            "INSERT INTO rules(target,kind,policy) VALUES(?1,?2,?3)
            ON CONFLICT(target,kind) DO UPDATE SET policy=excluded.policy",
            params![target, kind, policy],
        )
        .map_err(db_error)?;
    } else {
        db.execute(
            "DELETE FROM rules WHERE target=?1 AND kind=?2",
            params![target, kind],
        )
        .map_err(db_error)?;
    }
    Ok(())
}
