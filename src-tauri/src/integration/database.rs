use super::{files, Binding, Result, ALIAS, PROVIDERS};
use rusqlite::{params, Connection, OpenFlags, OptionalExtension};
use std::{path::Path, time::Duration};

const SCHEMA: &str = "FlClash 数据库结构不匹配，请检查版本或完成客户端升级后重试。";
const BUSY: &str = "无法安全读取或锁定 FlClash 数据库，请检查权限并在完全退出后重试。";
pub(super) const MODIFIED: &str = "原接入记录、脚本或附加规则已改变，请先检查并恢复原配置。";
const COLLISION: &str = "已有同名规则集或出口，请检查原订阅和附加规则。";

pub(super) trait Checked<T> {
    fn checked(self) -> Result<T>;
}
impl<T> Checked<T> for rusqlite::Result<T> {
    fn checked(self) -> Result<T> {
        self.map_err(|_| BUSY.to_owned())
    }
}

pub(super) fn open(home: &Path, write: bool) -> Result<Connection> {
    let db = home.join("database.sqlite");
    if !files::exists(&db)? {
        return Err("请先启动 FlClash 并添加订阅。".into());
    }
    let wal = files::exists(&home.join("database.sqlite-wal"))?;
    let shm = files::exists(&home.join("database.sqlite-shm"))?;
    if files::exists(&home.join("database.sqlite-journal"))? || (!write && wal != shm) {
        return Err(BUSY.into());
    }
    // Opening a WAL database read-only can still create -shm and -wal. When
    // both are absent, read an immutable snapshot and recheck before use.
    let flags = OpenFlags::SQLITE_OPEN_NOFOLLOW | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let conn = if write {
        Connection::open_with_flags(&db, flags | OpenFlags::SQLITE_OPEN_READ_WRITE)
    } else if wal {
        Connection::open_with_flags(&db, flags | OpenFlags::SQLITE_OPEN_READ_ONLY)
    } else {
        let mut url = url::Url::from_file_path(&db).map_err(|_| BUSY)?;
        url.set_query(Some("immutable=1"));
        Connection::open_with_flags(
            url.as_str(),
            flags | OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI,
        )
    }
    .checked()?;
    conn.busy_timeout(Duration::ZERO).checked()?;
    conn.execute_batch("PRAGMA trusted_schema=OFF; PRAGMA foreign_keys=ON;")
        .checked()?;
    if !write {
        conn.execute_batch("PRAGMA query_only=ON; BEGIN")
            .checked()?;
        validate(&conn)?;
        if !wal && files::exists(&home.join("database.sqlite-wal"))? {
            return Err(BUSY.into());
        }
    }
    Ok(conn)
}

// Drift v27 appends columns during upgrades. Match by name, not cid. Uppercase means NOT NULL,
// P is an INTEGER PRIMARY KEY (SQLite may report notnull=0 for rowid).
pub(super) fn validate(conn: &Connection) -> Result<()> {
    let version: i64 = conn
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .checked()?;
    if version != 27
        || conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='trigger' OR
        (name IN ('profiles','scripts','rules','disabled_rules') AND type!='table'))",
                [],
                |r| r.get::<_, bool>(0),
            )
            .checked()?
    {
        return Err(SCHEMA.into());
    }
    for (table, expected) in [
        ("profiles","id:P type:T label:T current_group_name:t url:T age_secret_key:t last_update_date:i extend_type:T script_id:i match_target:t exit_targets:t auto_update_duration_millis:I subscription_info:t auto_update:I trust_inbounds:I selected_map:T unfold_set:T order:i overrides:t"),
        ("scripts","id:P label:T last_update_time:I url:t order:i"),
        ("rules","id:P profile_id:i rule_action:T content:t rule_target:t rule_provider:t sub_rule:t no_resolve:I src:I order:t custom_exit:I"),
        ("disabled_rules","profile_id:I rule_id:I"),
    ] {
        let mut expected: std::collections::BTreeMap<_,_> = expected.split_ascii_whitespace()
            .enumerate().map(|(idx,field)| {
                let (name,code)=field.split_once(':').expect("static column declaration");
                let pk=if table=="disabled_rules" { idx+1 } else { usize::from(code=="P") };
                (name,(code,pk))
            }).collect();
        let mut stmt=conn.prepare(r#"SELECT name,type,"notnull",pk,hidden FROM pragma_table_xinfo(?)"#).checked()?;
        let mut rows=stmt.query([table]).checked()?;
        while let Some(row)=rows.next().checked()? {
            let name:String=row.get(0).checked()?;
            let (code,pk)=expected.remove(name.as_str()).ok_or(SCHEMA)?;
            let datatype=if code.eq_ignore_ascii_case("T") {"TEXT"}else{"INTEGER"};
            if row.get::<_,String>(1).checked()?!=datatype
                || (code!="P" && row.get::<_,bool>(2).checked()? != code.as_bytes()[0].is_ascii_uppercase())
                || row.get::<_,usize>(3).checked()? != pk || row.get::<_,bool>(4).checked()? {
                return Err(SCHEMA.into());
            }
        }
        if !expected.is_empty(){return Err(SCHEMA.into());}
    }
    // Do not allow an unexpected cascade on deletion of helper-owned rows.
    let extra:bool=conn.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_schema s, pragma_foreign_key_list(s.name) f
        WHERE s.type='table' AND (f.\"table\"='scripts' COLLATE NOCASE OR
        (f.\"table\"='rules' COLLATE NOCASE AND NOT(s.name='disabled_rules' AND f.\"from\"='rule_id' AND f.\"to\"='id'))))",[],|r|r.get(0)).checked()?;
    if extra {
        return Err(SCHEMA.into());
    }
    Ok(())
}

pub(super) fn backup(home: &Path, root: &Path) -> Result<()> {
    // A separate reader sees the committed preimage while BEGIN IMMEDIATE
    // excludes other writers. Copying database.sqlite alone can lose WAL rows.
    let dest = root.join("before-connect.sqlite");
    files::exists(&dest)?;
    let tmp = tempfile::NamedTempFile::new_in(root).map_err(|_| files::IO)?;
    open(home, false)?
        .backup("main", tmp.path(), None)
        .map_err(|_| "配置快照失败，请检查磁盘空间后重试。")?;
    tmp.as_file().sync_all().map_err(|_| files::IO)?;
    tmp.persist(&dest).map_err(|_| files::IO)?;
    files::sync_parent(&dest)
}

pub(super) struct Profile {
    pub id: i64,
    pub name: String,
    pub kind: String,
    pub ext: String,
    pub script: Option<i64>,
    pub origin: String,
}
pub(super) fn profiles(c: &Connection) -> Result<Vec<Profile>> {
    let mut q=c.prepare("SELECT id,label,type,extend_type,script_id,url FROM profiles ORDER BY \"order\" NULLS LAST,id").checked()?;
    let rows = q
        .query_map([], |r| {
            Ok(Profile {
                id: r.get(0)?,
                name: r.get(1)?,
                kind: r.get(2)?,
                ext: r.get(3)?,
                script: r.get(4)?,
                origin: files::hash(r.get::<_, String>(5)?.as_bytes()),
            })
        })
        .checked()?;
    rows.collect::<rusqlite::Result<Vec<_>>>().checked()
}

pub(super) fn available(c: &Connection, p: &Profile) -> Result<()> {
    if p.id <= 0 || !matches!(p.kind.as_str(), "file" | "url") {
        return Err("仅支持普通本地或远程订阅，请检查配置类型。".into());
    }
    if !matches!(
        (p.ext.as_str(), p.script),
        ("standard", None) | ("script", Some(1..))
    ) {
        return Err("订阅扩展类型或脚本绑定异常，助手不会接管。".into());
    }
    let conflict: bool = c
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM rules WHERE (profile_id=?1 OR profile_id IS NULL)
        AND (instr(content,'fh-v1-') OR instr(rule_provider,'fh-v1-') OR rule_target=?2))",
            params![p.id, ALIAS],
            |r| r.get(0),
        )
        .checked()?;
    if conflict {
        return Err(COLLISION.into());
    }
    Ok(())
}

// FlClash fractional indexing: Z has one base62 digit, Y has two, etc.
// Reserve a whole earlier integer block without reordering existing rows.
pub(super) fn orders(c: &Connection, id: i64) -> Result<[String; 9]> {
    let first: Option<String> = c
        .query_row(
            "SELECT min(\"order\") FROM rules WHERE profile_id=?",
            [id],
            |r| r.get(0),
        )
        .checked()?;
    let head = match first.as_deref().unwrap_or("a0").as_bytes().first() {
        Some(b'a'..=b'z') => b'Z',
        Some(v @ b'B'..=b'Z') => v - 1,
        _ => return Err("无法安全排列原有附加规则，请检查其顺序。".into()),
    };
    let prefix = format!("{}{}", head as char, "z".repeat((b'Z' - head) as usize));
    Ok(std::array::from_fn(|i| {
        format!("{prefix}{}", (b'r' + i as u8) as char)
    }))
}

fn content(index: usize) -> String {
    let params = if index >= 6 { ",no-resolve" } else { "" };
    format!("((RULE-SET,{}{params}))", PROVIDERS[index])
}
fn outbound(index: usize) -> &'static str {
    ["REJECT", ALIAS, "DIRECT"][index % 3]
}
fn label(id: i64) -> String {
    format!("FlClash Helper {id}")
}

pub(super) fn verify(c: &Connection, p: &Profile, b: &Binding, priority: bool) -> Result<()> {
    if p.id <= 0
        || !matches!(p.kind.as_str(), "file" | "url")
        || p.ext != "script"
        || p.script != Some(b.sid)
    {
        return Err(MODIFIED.into());
    }
    let ok:bool=c.query_row("SELECT EXISTS(SELECT 1 FROM scripts WHERE id=?1 AND label=?2 AND last_update_time=?3 AND url IS NULL)
        AND (SELECT count(*) FROM profiles WHERE script_id=?1)=1",params![b.sid,label(p.id),b.stamp],|r|r.get(0)).checked()?;
    if !ok {
        return Err(MODIFIED.into());
    }
    let mut q=c.prepare("SELECT id,rule_action,content,rule_target,\"order\",rule_provider IS NULL AND sub_rule IS NULL AND no_resolve=0 AND src=0 AND custom_exit=0
        AND NOT EXISTS(SELECT 1 FROM disabled_rules WHERE rule_id=rules.id) FROM rules WHERE profile_id=? ORDER BY \"order\" NULLS LAST").checked()?;
    let mut rows = q.query([p.id]).checked()?;
    let mut seen = 0;
    while let Some(r) = rows.next().checked()? {
        let rid: i64 = r.get(0).checked()?;
        let Some(i) = b.rules.iter().position(|x| *x == rid) else {
            if priority && seen != 9 {
                return Err("助手入口已不在最前，请检查订阅的附加规则顺序。".into());
            }
            if r.get::<_, Option<String>>(2)
                .checked()?
                .is_some_and(|s| s.contains("fh-v1-"))
                || r.get::<_, Option<String>>(3).checked()?.as_deref() == Some(ALIAS)
            {
                return Err(COLLISION.into());
            }
            continue;
        };
        if i != seen
            || r.get::<_, String>(1).checked()? != "OR"
            || r.get::<_, Option<String>>(2).checked()?.as_deref() != Some(&content(i))
            || r.get::<_, Option<String>>(3).checked()?.as_deref() != Some(outbound(i))
            || r.get::<_, Option<String>>(4).checked()?.as_ref() != Some(&b.order[i])
            || !r.get::<_, bool>(5).checked()?
        {
            return Err(MODIFIED.into());
        }
        seen += 1;
    }
    if seen != 9 {
        return Err(MODIFIED.into());
    }
    Ok(())
}

pub(super) fn change(
    c: &Connection,
    id: i64,
    old: Option<&Binding>,
    new: Option<&Binding>,
) -> Result<()> {
    if let Some(b) = new {
        c.execute(
            "INSERT INTO scripts(id,label,last_update_time) VALUES(?,?,?)",
            params![b.sid, label(id), b.stamp],
        )
        .checked()?;
        if old.is_none() {
            for i in 0..9 {
                c.execute("INSERT INTO rules(id,profile_id,rule_action,content,rule_target,\"order\",no_resolve,src,custom_exit)
                    VALUES(?,?,'OR',?,?,?,0,0,0)",params![b.rules[i],id,content(i),outbound(i),b.order[i]]).checked()?;
            }
        }
    }
    // Only the temporary helper script belongs to us. The previous script row
    // stays intact, including when it is shared with another subscription.
    let original = old.or(new).and_then(Binding::original_id);
    let before = old.map(|b| b.sid).or(original);
    let after = new.map(|b| b.sid).or(original);
    let mode = |id: Option<i64>| if id.is_some() { "script" } else { "standard" };
    let updated = c
        .execute(
            "UPDATE profiles SET extend_type=?1,script_id=?2 WHERE id=?3 AND script_id IS ?4 AND extend_type=?5",
            params![mode(after), after, id, before, mode(before)],
        )
        .checked()?;
    if updated != 1 {
        return Err(MODIFIED.into());
    }
    if let Some(b) = old {
        if new.is_none() {
            for rule in b.rules {
                if c.execute(
                    "DELETE FROM rules WHERE id=? AND profile_id=?",
                    params![rule, id],
                )
                .checked()?
                    != 1
                {
                    return Err(MODIFIED.into());
                }
            }
        }
        if c.execute("DELETE FROM scripts WHERE id=?", [b.sid])
            .checked()?
            != 1
        {
            return Err(MODIFIED.into());
        }
    }
    Ok(())
}

pub(super) fn unused(c: &Connection, sid: i64) -> Result<bool> {
    c.query_row("SELECT NOT EXISTS(SELECT 1 FROM scripts WHERE id=?1) AND NOT EXISTS(SELECT 1 FROM profiles WHERE script_id=?1)",[sid],|r|r.get(0)).optional().checked().map(|v|v==Some(true))
}
