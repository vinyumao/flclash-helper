use super::*;

fn memory() -> Store {
    Store::open(Path::new(":memory:")).unwrap()
}

#[test]
fn scopes_follow_private_suffixes_idna_and_single_ips() {
    let mut store = memory();
    for (host, target, kind) in [
        ("CDN.assets.example.CO.UK.", "example.co.uk", "suffix"),
        ("docs.example.github.io", "example.github.io", "suffix"),
        ("www.bücher.example", "xn--bcher-kva.example", "suffix"),
        ("192.0.2.8", "192.0.2.8", "ipv4"),
        ("[2001:0db8::8]", "2001:db8::8", "ipv6"),
    ] {
        let result = store
            .read(&json!({"action":"preview","host":host,"exact":false}))
            .unwrap();
        assert_eq!(result["target"], target);
        assert_eq!(result["kind"], kind);
    }
    for host in [
        "github.io",
        "co.uk",
        "user@example.org",
        "https://example.com",
        "01.2.3.4",
        "192.8",
        "0xc0000208",
        "3221225992",
        "192.0.2.8/24",
        "example.org:80",
        "example..org",
        "-a.example",
        "a.example\nb.example",
        "[2001:db8::8]:80",
        "example%2eorg",
    ] {
        assert!(
            store
                .read(&json!({"action":"preview","host":host,"exact":true}))
                .is_err(),
            "{host}"
        );
    }
    for (target, kind) in [
        ("cdn.example.org", "suffix"),
        ("192.0.2.8", "exact"),
        ("co.uk", "suffix"),
        ("192.0.2.8", "ipv6"),
        ("example.org", "ipv4"),
    ] {
        assert!(store
            .change(&json!({"action":"set","target":target,"kind":kind,"policy":"proxy"}))
            .is_err());
    }
    assert_eq!(store.count().unwrap(), 0);
    assert!(!store.dirty().unwrap());
    store
        .change(
            &json!({"action":"set","target":"bücher.example","kind":"suffix","policy":"direct"}),
        )
        .unwrap();
    let search =
        json!({"action":"list","query":"BÜCHER","kind":"","policy":"","page":1,"pageSize":100});
    assert_eq!(store.read(&search).unwrap()["total"], 1);
}

#[test]
fn durable_undo_and_retry_only_affect_the_selected_scope() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("rules.sqlite3");
    let mut store = Store::open(&path).unwrap();
    let suffix = json!({"action":"set","target":"example.org","kind":"suffix","policy":"direct"});
    let exact = json!({"action":"set","target":"a.example.org","kind":"exact","policy":"proxy"});
    let remove = json!({"action":"remove","target":"a.example.org","kind":"exact"});
    let preview = json!({"action":"preview","host":"a.example.org","exact":true});
    let old_token = store.change(&suffix).unwrap().unwrap();
    store.change(&exact).unwrap();
    store.mark_clean().unwrap();
    assert_eq!(store.change(&exact).unwrap(), None);
    assert!(store.dirty().unwrap());
    assert_eq!(store.count().unwrap(), 2);
    assert!(store
        .change(&json!({"action":"undo","token":old_token}))
        .is_err());
    let mut updated = exact.clone();
    updated["policy"] = json!("reject");
    let token = store.change(&updated).unwrap().unwrap();
    assert_eq!(store.read(&preview).unwrap()["rule"]["policy"], "reject");
    store
        .change(&json!({"action":"undo","token":token}))
        .unwrap();
    let token = store.change(&remove).unwrap().unwrap();
    let result = store.read(&preview).unwrap();
    assert!(result["rule"].is_null());
    assert_eq!(result["inherited"]["policy"], "direct");
    drop(store);

    let mut store = Store::open(&path).unwrap();
    assert!(store.dirty().unwrap());
    let undo = json!({"action":"undo","token":token});
    store.change(&undo).unwrap();
    assert_eq!(store.read(&preview).unwrap()["rule"]["policy"], "proxy");
    assert!(store.change(&undo).is_err());
    store.mark_clean().unwrap();

    // Fail the last statement, after both rules and undo have already changed.
    store
        .db
        .execute_batch(
            "CREATE TRIGGER fail BEFORE INSERT ON pending BEGIN SELECT RAISE(ABORT,'fail'); END;",
        )
        .unwrap();
    assert!(store.change(&updated).is_err());
    assert_eq!(store.read(&preview).unwrap()["rule"]["policy"], "proxy");
    assert!(!store.dirty().unwrap());
}

#[test]
fn page_and_count_share_filters_and_clamp_after_removal() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("rules.sqlite3");
    let mut store = Store::open(&db).unwrap();
    let tx = store.db.transaction().unwrap();
    for i in 0..5000 {
        let kind = if i % 2 == 0 {
            Kind::Exact
        } else {
            Kind::Suffix
        };
        let policy = if i % 3 == 0 {
            Policy::Proxy
        } else {
            Policy::Direct
        };
        write(&tx, &format!("site{i:04}.example"), kind, Some(policy)).unwrap();
    }
    tx.commit().unwrap();
    drop(store);
    let mut store = Store::open(&db).unwrap();
    let mut query = json!({"action":"list","query":"SITE4","kind":"exact","policy":"proxy","page":9,"pageSize":20});
    let result = store.read(&query).unwrap();
    assert_eq!(result["total"], 167);
    assert_eq!(result["items"][0]["target"], "site4962.example");
    assert_eq!(result["items"][6]["target"], "site4998.example");
    query = json!({"action":"list","query":"","kind":"","policy":"","page":101,"pageSize":50});
    let new = json!({"action":"set","target":"zzz.example","kind":"exact","policy":"direct"});
    let token = store.change(&new).unwrap().unwrap();
    assert_eq!(
        store.read(&query).unwrap()["items"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    store
        .change(&json!({"action":"undo","token":token}))
        .unwrap();
    let result = store.read(&query).unwrap();
    assert_eq!(result["page"], 100);
    assert_eq!(result["total"], 5000);
    assert_eq!(result["items"][0]["target"], "site4950.example");
    assert_eq!(store.snapshot().unwrap().len(), 5000);
    query["query"] = json!("%");
    assert_eq!(store.read(&query).unwrap()["total"], 0);
}

#[test]
fn stale_public_suffix_is_excluded_but_removable() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("rules.sqlite3");
    let store = Store::open(&db).unwrap();
    write(&store.db, "github.io", Kind::Suffix, Some(Policy::Reject)).unwrap();
    drop(store);
    let mut store = Store::open(&db).unwrap();
    assert!(store.dirty().unwrap());
    assert!(store.snapshot().unwrap().is_empty());
    assert_eq!(store.suspended_target().unwrap(), Some("github.io"));
    let msg = json!({"action":"preview","host":"github.io","exact":false});
    assert_eq!(store.read(&msg).unwrap()["suspended"], true);
    assert!(store
        .change(&json!({"action":"set","target":"github.io","kind":"suffix","policy":"direct"}))
        .is_err());
    let token = store
        .change(&json!({"action":"remove","target":"github.io","kind":"suffix"}))
        .unwrap()
        .unwrap();
    assert_eq!(store.suspended_target().unwrap(), None);
    assert!(store.read(&msg).is_err());
    drop(store);
    let mut store = Store::open(&db).unwrap();
    store
        .change(&json!({"action":"undo","token":token}))
        .unwrap();
    assert!(store.snapshot().unwrap().is_empty());
}
