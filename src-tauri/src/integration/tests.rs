use super::*;
use crate::rules::{Kind, Policy};
use std::fs;
use tempfile::TempDir;

#[test]
fn controller_reads_fresh_preferences_and_does_not_reuse_stale_secrets() {
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::time::Duration;

    let dir = TempDir::new().unwrap();
    let home = dir.path();
    let path = home.join("shared_preferences.json");
    let save = |address: &str, secret: &str| {
        let config = json!({"patchClashConfig":{"mode":"rule","external-controller":address,"secret":secret}});
        fs::write(
            &path,
            json!({"flutter.config":config.to_string()}).to_string(),
        )
        .unwrap();
    };
    assert!(matches!(
        controller_at(home, false),
        Err(ControllerIssue::Stopped)
    ));
    assert!(matches!(
        controller_at(home, true),
        Err(ControllerIssue::Unreadable)
    ));
    save("", "ignored");
    assert!(matches!(
        controller_at(home, true),
        Err(ControllerIssue::Disabled)
    ));
    assert_eq!(rule_mode(home), Some(true));

    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let address = listener.local_addr().unwrap().to_string();
    let server = std::thread::spawn(move || {
        for token in ["first", "second", "invalid"] {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            let lines = BufReader::new(&stream)
                .lines()
                .map(|s| s.unwrap().to_lowercase())
                .take_while(|s| !s.is_empty())
                .collect::<Vec<_>>();
            assert!(lines[0].starts_with("get /connections "));
            assert!(lines.contains(&format!("authorization: bearer {token}")));
            let status = if token == "invalid" {
                "401 Unauthorized"
            } else {
                "200 OK"
            };
            let body =
                json!({"connections":[{"metadata":{"host":"private.example.org"}}]}).to_string();
            write!(
                stream,
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
        }
    });
    for token in ["first", "second", "invalid"] {
        save(&address, token);
        let before = fs::read(&path).unwrap();
        let controller = controller_at(home, true).unwrap();
        let result = tauri::async_runtime::block_on(controller.check());
        assert_eq!(result.is_ok(), token != "invalid");
        assert_eq!(fs::read(&path).unwrap(), before);
    }
    server.join().unwrap();
    fs::write(&path, b"{").unwrap();
    assert!(matches!(
        controller_at(home, true),
        Err(ControllerIssue::Unreadable)
    ));
    save("", "");
    assert!(matches!(
        controller_at(home, true),
        Err(ControllerIssue::Disabled)
    ));
}

// Only synthetic fixtures. A real installation is never discovered in tests.
const TABLES: &str = r#"
PRAGMA journal_mode=WAL;
PRAGMA user_version=27;
CREATE TABLE profiles(id INTEGER PRIMARY KEY,type TEXT NOT NULL,label TEXT NOT NULL,
 current_group_name TEXT,url TEXT NOT NULL,age_secret_key TEXT,last_update_date INTEGER,
 extend_type TEXT NOT NULL,script_id INTEGER,match_target TEXT,exit_targets TEXT,
 auto_update_duration_millis INTEGER NOT NULL,subscription_info TEXT,auto_update INTEGER NOT NULL,
 trust_inbounds INTEGER NOT NULL DEFAULT 0,selected_map TEXT NOT NULL,unfold_set TEXT NOT NULL,
 "order" INTEGER,overrides TEXT);
CREATE TABLE scripts(id INTEGER PRIMARY KEY,label TEXT NOT NULL,last_update_time INTEGER NOT NULL,url TEXT,"order" INTEGER);
CREATE TABLE rules(id INTEGER PRIMARY KEY,profile_id INTEGER REFERENCES profiles(id) ON DELETE CASCADE,
 rule_action TEXT NOT NULL,content TEXT,rule_target TEXT,rule_provider TEXT,sub_rule TEXT,
 no_resolve INTEGER NOT NULL DEFAULT 0,src INTEGER NOT NULL DEFAULT 0,"order" TEXT,custom_exit INTEGER NOT NULL DEFAULT 0);
CREATE TABLE disabled_rules(profile_id INTEGER NOT NULL REFERENCES profiles(id) ON DELETE CASCADE,
 rule_id INTEGER NOT NULL REFERENCES rules(id) ON DELETE CASCADE,PRIMARY KEY(profile_id,rule_id));
INSERT INTO profiles(id,type,label,url,extend_type,auto_update_duration_millis,auto_update,selected_map,unfold_set)
 VALUES(1,'url','A','','standard',0,0,'{}','[]'), (2,'file','B','','standard',0,0,'{}','[]'),
 (3,'url','C','','script',0,0,'{}','[]'), (4,'custom','D','','standard',0,0,'{}','[]');
INSERT INTO scripts VALUES(7,'Prior',1,NULL,NULL);
UPDATE profiles SET script_id=7 WHERE id=3;
INSERT INTO rules (id,profile_id,rule_action,content,rule_target,"order") VALUES
 (1,1,'DOMAIN','prior.test','DIRECT','Z0'), (2,NULL,'DOMAIN','global.test','REJECT','a0');
INSERT INTO disabled_rules VALUES(1,2);
"#;
const YAML: &str = "proxies: [{name: node, type: http, server: 192.0.2.1, port: 8080}]
proxy-groups: [{name: group, type: select, proxies: [node]}]\nrules: [MATCH]\n";

struct Lab {
    _tmp: TempDir,
    home: PathBuf,
    root: PathBuf,
}
impl Lab {
    fn new(upgraded: bool) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        #[cfg(unix)]
        let base = tmp.path().canonicalize().unwrap();
        // canonicalize() on Windows adds a verbatim prefix, which discovery rejects.
        #[cfg(windows)]
        let base = tmp.path();
        let home = base.join("fixture");
        let root = base.join("helper");
        fs::create_dir(&root).unwrap();
        fs::create_dir_all(home.join("profiles")).unwrap();
        fs::write(home.join("FlClash.lock"), "").unwrap();
        let db = Connection::open(home.join("database.sqlite")).unwrap();
        if upgraded {
            let ddl = TABLES
                .replace("age_secret_key TEXT,", "")
                .replace("exit_targets TEXT,", "")
                .replace("trust_inbounds INTEGER NOT NULL DEFAULT 0,", "");
            db.execute_batch(&ddl).unwrap();
            db.execute_batch(
                "ALTER TABLE profiles ADD COLUMN age_secret_key TEXT;
                ALTER TABLE profiles ADD COLUMN exit_targets TEXT;
                ALTER TABLE profiles ADD COLUMN trust_inbounds INTEGER NOT NULL DEFAULT 0;",
            )
            .unwrap();
        } else {
            db.execute_batch(TABLES).unwrap();
        }
        for id in 1..=2 {
            fs::write(files::source(&home, id), YAML).unwrap();
        }
        Self {
            _tmp: tmp,
            home,
            root,
        }
    }
    fn configure(&self, v: Value, attach: bool, rules: &[Rule]) -> Result<String> {
        configure(&self.root, &self.home, &self.selection(v, attach)?, rules)
    }
    fn selection(&self, v: Value, attach: bool) -> Result<Value> {
        let view = status_at(&self.root, &self.home)?;
        let mut chosen = vec![];
        for entry in v.as_array().unwrap() {
            let id = if attach { &entry["id"] } else { entry };
            chosen.push(
                view["profiles"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|p| p["id"] == *id)
                    .ok_or("missing")?,
            );
        }
        Ok(
            json!({"action":if attach {"connect"}else{"disconnect"}, "expectedProfiles":chosen, "profiles":v,"ids":v}),
        )
    }
    fn send(&self, rules: &[Rule]) -> Value {
        publish::distribute(&self.home, &mut State::load(&self.root).unwrap(), rules).unwrap()
    }
    fn db(&self) -> Connection {
        Connection::open(self.home.join("database.sqlite")).unwrap()
    }
    fn provider(&self, id: i64, i: usize) -> String {
        fs::read_to_string(files::provider(&self.home, id, i)).unwrap()
    }
}

fn both() -> Value {
    json!([{"id":"1","target":"group"},{"id":"2","target":"node"}])
}
fn rules() -> Vec<Rule> {
    [
        ("example.test", Kind::Suffix, Policy::Reject),
        ("api.example.test", Kind::Exact, Policy::Direct),
        ("192.0.2.9", Kind::Ipv4, Policy::Proxy),
        ("2001:db8::9", Kind::Ipv6, Policy::Reject),
    ]
    .map(|(target, kind, policy)| Rule {
        target: target.into(),
        kind,
        policy,
    })
    .to_vec()
}

// Same structure as a local rule-provider override, with no real addresses.
const ADD_PROVIDER: &str = r#"const main = (config) => {
  config["rule-providers"] = config["rule-providers"] || {};
  config["rule-providers"]["extra"] = { type: "http", behavior: "domain", format: "yaml", url: "https://example.test/extra.txt", path: "./extra.yaml", interval: 86400 };
  const rules = (config.rules || []).filter(r => !r.startsWith("RULE-SET,extra,"));
  const i = rules.findIndex(r => r.trim().toUpperCase().startsWith("MATCH,"));
  rules.splice(i < 0 ? rules.length : i, 0, "RULE-SET,extra,group");
  config.rules = rules;
  return config;
}"#;

fn scripted_lab() -> Lab {
    let lab = Lab::new(false);
    // Use the same original script for two different profiles.
    lab.db()
        .execute_batch("UPDATE profiles SET extend_type='script',script_id=7 WHERE id=1")
        .unwrap();
    fs::create_dir(lab.home.join("scripts")).unwrap();
    fs::write(files::script(&lab.home, 7), ADD_PROVIDER).unwrap();
    lab
}

#[test]
fn compose_remap_and_release_restore_exact_shared_binding() {
    let lab = scripted_lab();
    let original = files::script(&lab.home, 7);
    let initial = status_at(&lab.root, &lab.home).unwrap();
    assert!(initial["profiles"][0]["scriptRevision"].is_string());
    assert!(initial["profiles"][0]["reason"].is_null());
    assert!(!initial.to_string().contains("extra.txt"));
    lab.configure(both(), true, &rules()).unwrap();
    let active = State::load(&lab.root).unwrap().active;
    assert!(active[&2].original.is_none());
    let first = files::script(&lab.home, active[&1].sid);
    let code = fs::read_to_string(&first).unwrap();
    assert_eq!(code.matches(ADD_PROVIDER).count(), 1);
    assert!(code.contains("applyHelper(prior(config))"));
    assert!(code.contains("fh-v1-exact-direct"));
    assert_eq!(lab.send(&[])["state"], "pending");
    lab.configure(json!([{"id":"1","target":"node"}]), true, &[])
        .unwrap();
    let state = State::load(&lab.root).unwrap();
    assert_eq!(state.active[&1].original_id(), Some(7));
    assert!(!first.exists());
    let second = files::script(&lab.home, state.active[&1].sid);
    assert_eq!(
        fs::read_to_string(&second)
            .unwrap()
            .matches(ADD_PROVIDER)
            .count(),
        1
    );
    assert_eq!(database::profiles(&lab.db()).unwrap()[2].script, Some(7));
    lab.configure(json!(["1", "2"]), false, &[]).unwrap();
    let db = lab.db();
    let rows = database::profiles(&db).unwrap();
    assert_eq!(rows[0].ext, "script");
    assert_eq!(rows[0].script, Some(7));
    assert_eq!(rows[1].ext, "standard");
    assert_eq!(rows[1].script, None);
    assert_eq!(rows[2].script, Some(7));
    assert_eq!(fs::read_to_string(&original).unwrap(), ADD_PROVIDER);
    assert!(!second.exists());
    assert_eq!(db.query_row("SELECT count(*) FROM scripts WHERE id=7 AND label='Prior' AND last_update_time=1 AND url IS NULL",[],|r|r.get::<_,i64>(0)).unwrap(),1);
    assert_eq!(
        db.query_row("SELECT count(*) FROM rules", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        2
    );
}

#[test]
fn script_changes_cannot_bypass_confirmation_or_replace_user_files() {
    let lab = scripted_lab();
    let original = files::script(&lab.home, 7);
    let pick = json!([{"id":"1","target":"group"}]);
    let request = lab.selection(pick.clone(), true).unwrap();
    let edited = "function main(c) { c.rules.unshift('DOMAIN,example.test,DIRECT'); return c; }";
    fs::write(&original, edited).unwrap();
    assert!(configure(&lab.root, &lab.home, &request, &[]).is_err());
    lab.configure(pick, true, &[]).unwrap();
    let active = State::load(&lab.root).unwrap().active;
    let combined = files::script(&lab.home, active[&1].sid);
    let copy = fs::read(&combined).unwrap();
    fs::write(&original, ADD_PROVIDER).unwrap();
    assert_eq!(lab.send(&rules())["state"], "partial");
    assert!(lab.configure(json!(["1"]), false, &[]).is_err());
    assert_eq!(fs::read(&combined).unwrap(), copy);
    fs::write(&original, edited).unwrap();
    fs::write(&combined, "changed").unwrap();
    assert!(lab.configure(json!(["1"]), false, &[]).is_err());
    assert_eq!(fs::read_to_string(&combined).unwrap(), "changed");
    assert_eq!(fs::read_to_string(&original).unwrap(), edited);
    fs::write(&combined, copy).unwrap();
    lab.db()
        .execute_batch("DELETE FROM scripts WHERE id=7")
        .unwrap();
    assert!(lab.configure(json!(["1"]), false, &[]).is_err());
    assert_eq!(
        database::profiles(&lab.db()).unwrap()[0].script,
        Some(active[&1].sid)
    );
}

#[test]
fn rejects_ambiguous_scripts_without_writing() {
    let lab = scripted_lab();
    let original = files::script(&lab.home, 7);
    for text in [
        "function main(c){ c.proxies=[]; return c; }",
        "function main(c){ return c; } main({});",
        "function main(c){ c.rules.push('RULE-SET,fh-v1-ip-direct,DIRECT'); return c; }",
        "async function main(c){ return c; }",
        "function main(c){ return\n c; }",
    ] {
        fs::write(&original, text).unwrap();
        assert!(lab.configure(both(), true, &[]).is_err());
        assert_eq!(fs::read_to_string(&original).unwrap(), text);
    }
    fs::write(&original, ADD_PROVIDER).unwrap();
    lab.db()
        .execute_batch("UPDATE scripts SET url='https://example.test/script' WHERE id=7")
        .unwrap();
    assert!(lab.configure(both(), true, &[]).is_err());
    assert!(!lab.root.join("connections-v1.json").exists());
    assert_eq!(database::profiles(&lab.db()).unwrap()[0].script, Some(7));
}

#[test]
fn recover_scripted_profile_on_either_side_of_commit() {
    let lab = scripted_lab();
    let pick = json!([{"id":"1","target":"group"}]);
    lab.configure(pick.clone(), true, &[]).unwrap();
    let mut state = State::load(&lab.root).unwrap();
    let b = state.active.remove(&1).unwrap();
    state.staged.insert(1, Some(b.clone()));
    state.save().unwrap();
    lab.configure(pick.clone(), true, &[]).unwrap();
    assert_eq!(State::load(&lab.root).unwrap().active[&1].sid, b.sid);

    let mut state = State::load(&lab.root).unwrap();
    state.staged.insert(1, None);
    lab.configure(json!(["1"]), false, &[]).unwrap();
    state.digest = files::digest(&state.path).unwrap();
    state.save().unwrap();
    lab.configure(json!(["1"]), false, &[]).unwrap();
    assert_eq!(database::profiles(&lab.db()).unwrap()[0].script, Some(7));

    let mut state = State::load(&lab.root).unwrap();
    state.staged.insert(1, Some(b));
    state.save().unwrap();
    lab.configure(pick, true, &[]).unwrap();
    lab.configure(json!(["1"]), false, &[]).unwrap();
    assert_eq!(database::profiles(&lab.db()).unwrap()[0].script, Some(7));
    assert_eq!(
        fs::read_to_string(files::script(&lab.home, 7)).unwrap(),
        ADD_PROVIDER
    );
}

#[test]
fn upgraded_database_attach_publish_remap_detach_preserves_user_data() {
    let lab = Lab::new(true);
    let home = &lab.home;
    let root = &lab.root;
    assert_eq!(
        status_at(root, home).unwrap()["profiles"][0]["target"],
        "group"
    );
    lab.configure(both(), true, &rules()).unwrap();
    let before = Connection::open(root.join("before-connect.sqlite")).unwrap();
    assert!(database::profiles(&before).unwrap()[0].script.is_none());
    drop(before);
    let original = State::load(root).unwrap().active[&1].sid;
    assert_eq!(status_at(root, home).unwrap()["connected"], 2);
    assert!(lab.configure(both(), true, &rules()).is_err());
    assert_eq!(State::load(root).unwrap().active[&1].sid, original);
    for id in 1..=2 {
        assert!(lab.provider(id, 2).contains("api.example.test"));
        assert!(lab.provider(id, 3).contains("+.example.test"));
        assert!(lab.provider(id, 7).contains("192.0.2.9/32"));
        assert!(lab.provider(id, 6).contains("2001:db8::9/128"));
    }
    let db = lab.db();
    let order: Vec<String> = db
        .prepare("SELECT content FROM rules WHERE profile_id=1 ORDER BY \"order\"")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    assert_eq!(order[2], "((RULE-SET,fh-v1-exact-direct))");
    assert_eq!(order[6], "((RULE-SET,fh-v1-ip-reject,no-resolve))");
    assert_eq!(order[9], "prior.test");
    db.execute_batch(
        "INSERT INTO rules(id,profile_id,rule_action,content) VALUES (9,1,'DOMAIN','later.test')",
    )
    .unwrap();
    drop(db);
    let snapshot = fs::read(home.join("database.sqlite")).unwrap();
    let mut updated = rules();
    updated[0].policy = Policy::Direct;
    assert_eq!(lab.send(&updated)["state"], "pending");
    assert!(!lab.provider(1, 3).contains("example.test"));
    assert!(lab.provider(2, 5).contains("+.example.test"));
    assert_eq!(lab.send(&[])["state"], "pending");
    assert_eq!(snapshot, fs::read(home.join("database.sqlite")).unwrap());
    assert!(!home.join("database.sqlite-wal").exists());
    lab.configure(json!([{"id":"1","target":"node"}]), true, &[])
        .unwrap();
    assert!(!files::script(home, original).exists());
    lab.configure(json!(["1", "2"]), false, &[]).unwrap();
    assert!(!files::provider(home, 1, 3).exists());
    let db = lab.db();
    for (table, n) in [("scripts", 1), ("rules", 3), ("disabled_rules", 1)] {
        assert_eq!(
            db.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            n
        );
    }
    assert_eq!(fs::read_to_string(files::source(home, 1)).unwrap(), YAML);
}

#[test]
fn invalid_mapping_and_modified_files_do_not_block_other_profiles() {
    let lab = Lab::new(false);
    lab.configure(both(), true, &[]).unwrap();
    let path = files::provider(&lab.home, 1, 0);
    fs::write(&path, "outside").unwrap();
    assert_eq!(lab.send(&rules())["state"], "partial");
    assert!(lab.provider(2, 7).contains("/32"));
    assert!(lab.configure(json!(["1"]), false, &[]).is_err());
    assert_eq!(fs::read_to_string(&path).unwrap(), "outside");
    fs::remove_file(&path).unwrap();
    assert_eq!(lab.send(&rules())["state"], "pending");
    fs::write(
        files::source(&lab.home, 1),
        YAML.replace("[node]", "[node, DIRECT]"),
    )
    .unwrap();
    assert_eq!(lab.send(&[])["state"], "partial");
    assert!(!lab.provider(1, 7).contains("/32"));
    let status = status_at(&lab.root, &lab.home).unwrap();
    assert_eq!(status["profiles"][0]["reason"], MAPPING);
    assert_eq!(status["connected"], 1);
    for invalid in ["rules: [MATCH]", "proxy-providers: {remote: {type: http}}"] {
        fs::write(files::source(&lab.home, 1), invalid).unwrap();
        assert_eq!(lab.send(&rules())["state"], "partial");
        assert!(lab.provider(1, 7).contains("/32"));
        assert_eq!(lab.send(&[])["state"], "partial");
        assert!(!lab.provider(1, 7).contains("/32"));
    }
    lab.db()
        .execute_batch("UPDATE rules SET content='changed' WHERE profile_id=2")
        .unwrap();
    assert!(lab.configure(json!(["2"]), false, &[]).is_err());
}

#[test]
fn rejects_unsafe_inputs_and_writers_before_mutating() {
    let lab = Lab::new(false);
    assert!(platform::discover().is_err());
    for id in ["../1", "01", "3", "4", "5"] {
        assert!(lab
            .configure(json!([{"id":id,"target":"node"}]), true, &[])
            .is_err());
    }
    let db = lab.db();
    db.execute_batch("BEGIN IMMEDIATE").unwrap();
    assert!(lab.configure(both(), true, &[]).is_err());
    db.execute_batch("ROLLBACK; PRAGMA user_version=28")
        .unwrap();
    assert!(lab.configure(both(), true, &[]).is_err());
    db.execute_batch("PRAGMA user_version=27; ALTER TABLE profiles ADD COLUMN unknown TEXT")
        .unwrap();
    assert!(lab.configure(both(), true, &[]).is_err());
    assert!(!lab.root.join("connections-v1.json").exists());
    assert!(!lab.home.join("scripts").exists());
}

#[cfg(unix)]
#[test]
fn rollback_after_file_failure_and_reject_symlink() {
    let lab = Lab::new(false);
    let path = lab.home.join("profiles/providers");
    std::os::unix::fs::symlink(&lab.root, &path).unwrap();
    assert!(lab.configure(both(), true, &[]).is_err());
    fs::remove_file(path).unwrap();
    fs::write(lab.home.join("scripts"), "blocked").unwrap();
    assert!(lab.configure(both(), true, &[]).is_err());
    assert!(database::profiles(&lab.db()).unwrap()[0].script.is_none());
    assert!(State::load(&lab.root).unwrap().active.is_empty());
    fs::remove_file(lab.home.join("scripts")).unwrap();
    lab.configure(both(), true, &[]).unwrap();
}

#[test]
fn reject_dependent_rules_before_detach_and_forget_deleted_profile() {
    let lab = Lab::new(false);
    lab.configure(both(), true, &[]).unwrap();
    let before = fs::read(lab.root.join("connections-v1.json")).unwrap();
    for row in [
        "(50,1,'RULE_SET','fh-v1-exact-direct','DIRECT')",
        "(50,NULL,'MATCH',NULL,'FlClash Helper Proxy')",
    ] {
        lab.db().execute_batch(&format!("INSERT INTO rules(id,profile_id,rule_action,rule_provider,rule_target) VALUES {row}")).unwrap();
        assert!(lab.configure(json!(["1"]), false, &[]).is_err());
        assert_eq!(
            before,
            fs::read(lab.root.join("connections-v1.json")).unwrap()
        );
        assert!(database::profiles(&lab.db()).unwrap()[0].script.is_some());
        lab.db()
            .execute_batch("DELETE FROM rules WHERE id=50")
            .unwrap();
    }
    lab.db()
        .execute_batch("PRAGMA foreign_keys=ON; DELETE FROM profiles WHERE id=1")
        .unwrap();
    assert_eq!(lab.send(&rules())["state"], "partial");
    let state = status_at(&lab.root, &lab.home).unwrap();
    assert!(state["profiles"]
        .as_array()
        .unwrap()
        .iter()
        .any(|p| p["id"] == "1" && p["connected"] == true));
    lab.configure(json!(["1"]), false, &[]).unwrap();
    assert!(files::provider(&lab.home, 1, 0).exists());
    assert_eq!(lab.send(&rules())["state"], "pending");
}

#[test]
fn interrupted_setup_is_actionable_before_and_after_sqlite_commit() {
    let lab = Lab::new(false);
    let request = json!([{"id":"1","target":"group"}]);
    lab.configure(request.clone(), true, &[]).unwrap();
    let mut state = State::load(&lab.root).unwrap();
    let binding = state.active.remove(&1).unwrap();
    state.staged.insert(1, Some(binding.clone()));
    state.save().unwrap();
    let status = status_at(&lab.root, &lab.home).unwrap();
    assert!(status["profiles"][0]["options"]
        .as_array()
        .unwrap()
        .contains(&json!("group")));
    assert_eq!(status["connected"], 0);
    lab.configure(request.clone(), true, &[]).unwrap();
    assert_eq!(State::load(&lab.root).unwrap().active[&1].sid, binding.sid);

    let mut state = State::load(&lab.root).unwrap();
    state.staged.insert(1, None);
    lab.configure(json!(["1"]), false, &[]).unwrap();
    state.digest = files::digest(&state.path).unwrap();
    state.save().unwrap();
    assert_eq!(
        status_at(&lab.root, &lab.home).unwrap()["profiles"][0]["connected"],
        true
    );
    lab.configure(json!(["1"]), false, &[]).unwrap();

    let mut state = State::load(&lab.root).unwrap();
    state.staged.insert(1, Some(binding));
    state.save().unwrap();
    fs::write(files::provider(&lab.home, 1, 0), "payload: []\n").unwrap();
    let status = status_at(&lab.root, &lab.home).unwrap();
    assert_eq!(status["profiles"][0]["target"], "group");
    lab.configure(request, true, &[]).unwrap();
    assert!(State::load(&lab.root).unwrap().staged.is_empty());
}

#[test]
fn changed_subscription_rejected_inside_transaction() {
    let lab = Lab::new(false);
    let selection = lab.selection(both(), true).unwrap();
    for sql in [
        "UPDATE profiles SET label='Changed' WHERE id=1",
        "UPDATE profiles SET label='A', url='https://example.test/' WHERE id=1",
    ] {
        lab.db().execute_batch(sql).unwrap();
        assert!(configure(&lab.root, &lab.home, &selection, &[]).is_err());
    }
    lab.db()
        .execute_batch("UPDATE profiles SET url='' WHERE id=1")
        .unwrap();
    fs::write(files::source(&lab.home, 1), format!("{YAML}# new data")).unwrap();
    assert!(configure(&lab.root, &lab.home, &selection, &[]).is_err());
    assert!(!lab.root.join("before-connect.sqlite").exists());
    assert!(!lab.home.join("scripts").exists());
    assert!(database::profiles(&lab.db()).unwrap()[0].script.is_none());
}

#[test]
fn rollback_journal_setup_backup_and_missing_provider_repair() {
    let lab = Lab::new(false);
    lab.db()
        .execute_batch("PRAGMA journal_mode=DELETE")
        .unwrap();
    lab.configure(both(), true, &rules()).unwrap();
    let before = Connection::open(lab.root.join("before-connect.sqlite")).unwrap();
    assert!(database::profiles(&before).unwrap()[0].script.is_none());
    drop(before);
    fs::remove_file(files::provider(&lab.home, 1, 2)).unwrap();
    assert_eq!(status_at(&lab.root, &lab.home).unwrap()["needsRetry"], true);
    assert_eq!(lab.send(&rules())["state"], "pending");
    assert_eq!(
        status_at(&lab.root, &lab.home).unwrap()["needsRetry"],
        false
    );
    assert!(lab.provider(1, 2).contains("api.example.test"));
    lab.configure(json!([{"id":"1","target":"node"}]), true, &rules())
        .unwrap();
    lab.configure(json!(["1", "2"]), false, &[]).unwrap();
}

#[test]
fn filtered_group_still_checks_the_existing_binding_and_cache() {
    let lab = Lab::new(false);
    lab.configure(both(), true, &rules()).unwrap();
    // A subscription update leaves only a quota message in a previously bound group.
    let source = YAML.replace("node", "流量已用完");
    fs::write(files::source(&lab.home, 1), source).unwrap();
    let status = status_at(&lab.root, &lab.home).unwrap();
    assert_eq!(status["connected"], 2);
    assert_eq!(status["profiles"][0]["options"], json!([]));
    assert_eq!(status["profiles"][0]["nodes"], json!([]));
    fs::remove_file(files::provider(&lab.home, 1, 2)).unwrap();
    assert_eq!(status_at(&lab.root, &lab.home).unwrap()["needsRetry"], true);
}
