//! FlClash has one script slot per profile. Never evaluate subscription code in
//! the helper. A separate, owned script runs both stages inside FlClash.
use super::{database::Checked, files, policy, Result, ALIAS};
use rusqlite::{Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::path::Path;

const INVALID: &str = "原脚本缺失或绑定异常，请在 FlClash 中检查脚本。";
const UNSUPPORTED: &str = "暂不支持此脚本。助手仅兼容可识别的本地规则补充脚本，原绑定未改动。";
pub(super) const CHANGED: &str =
    "原脚本已变化，请恢复接入时的原脚本后重新检查。助手不会覆盖原文件。";

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Original {
    pub sid: i64,
    pub revision: String,
    pub combined_hash: String,
}

pub(super) struct Source {
    sid: i64,
    pub revision: String,
    text: String,
}

impl Source {
    pub fn load(db: &Connection, home: &Path, sid: i64) -> Result<Self> {
        let (label, remote): (String, bool) = db
            .query_row(
                "SELECT label,coalesce(url,'')<>'' FROM scripts WHERE id=?1",
                [sid],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
            .checked()?
            .ok_or(INVALID)?;
        if sid <= 0 || label.starts_with("FlClash Helper ") {
            return Err(INVALID.into());
        }
        if remote {
            return Err("原脚本会从远程更新，暂不支持组合接入。".into());
        }
        let bytes = files::read(&files::script(home, sid)).map_err(|_| INVALID)?;
        // Saving the same script again can change its timestamp. Its ID, name
        // and exact bytes must match, so an exact restore is always possible.
        let revision = files::hash(
            format!(
                "{sid}:{}:{}",
                files::hash(label.as_bytes()),
                files::hash(&bytes)
            )
            .as_bytes(),
        );
        let text = String::from_utf8(bytes).map_err(|_| UNSUPPORTED)?;
        Ok(Self {
            sid,
            revision,
            text,
        })
    }

    pub fn compatible(&self) -> Result<()> {
        if self.text.contains("fh-v1-") || self.text.contains(ALIAS) {
            return Err("原脚本与助手的规则集或代理组名称冲突，无法接入。".into());
        }
        if !supported(&self.text) {
            return Err(UNSUPPORTED.into());
        }
        Ok(())
    }

    pub fn verify(&self, original: &Original) -> Result<()> {
        if self.sid != original.sid || self.revision != original.revision {
            return Err(CHANGED.into());
        }
        Ok(())
    }

    pub fn compose(&self, target: &str) -> (Original, String) {
        // Separate lexical scopes support both function main and const main.
        // Leave the legacy helper template byte-identical for existing bindings.
        let helper = policy::script(target);
        let script = format!(
            "function main(config) {{
  const prior = (() => {{
{}
;return main;
  }})();
  const applyHelper = (() => {{
{helper}
;return main;
  }})();
  return applyHelper(prior(config));
}}
",
            self.text
        );
        let original = Original {
            sid: self.sid,
            revision: self.revision.clone(),
            combined_hash: files::hash(script.as_bytes()),
        };
        (original, script)
    }

    pub fn unchanged(&self, home: &Path) -> Result<()> {
        if files::digest(&files::script(home, self.sid))? != Some(files::hash(self.text.as_bytes()))
        {
            return Err(CHANGED.into());
        }
        Ok(())
    }
}

// A small, deliberately closed syntax for additive rules. Match the entire
// program, including the return statement. Do not try to sanitize arbitrary JS.
fn tokens(mut text: &str) -> Option<Vec<&str>> {
    let mut out = Vec::new();
    while !text.is_empty() {
        text = text.trim_start_matches(|c: char| c.is_ascii_whitespace() || c == '\u{feff}');
        if text.is_empty() {
            break;
        }
        if text.starts_with("//") {
            text = text.split_once(['\r', '\n']).map_or("", |(_, tail)| tail);
            continue;
        }
        if let Some(rest) = text.strip_prefix("/*") {
            text = rest.split_once("*/")?.1;
            continue;
        }
        let size = match text.as_bytes()[0] {
            quote @ (b'"' | b'\'') => {
                let end = text[1..].find(quote as char)? + 1;
                if text[..end].contains(['\\', '\n', '\r']) {
                    return None;
                }
                end + 1
            }
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'_' => text
                .bytes()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == b'_')
                .count(),
            _ if text.starts_with("=>") || text.starts_with("||") => 2,
            c if b"{}[],;:.()=!?<".contains(&c) => 1,
            _ => return None,
        };
        out.push(&text[..size]);
        text = &text[size..];
    }
    Some(out)
}

fn literal(token: &str) -> Option<&str> {
    token
        .starts_with(['\'', '"'])
        .then(|| &token[1..token.len() - 1])
}

fn provider(fields: &[&str]) -> bool {
    let mut seen = std::collections::HashSet::new();
    let mut fields = fields;
    while !fields.is_empty() {
        let [key, ":", value, rest @ ..] = fields else {
            return false;
        };
        let key = literal(key).unwrap_or(key);
        if !seen.insert(key) {
            return false;
        }
        match key {
            "type" | "behavior" | "format" | "url" | "path" if literal(value).is_some() => (),
            "interval" if value.parse::<u32>().is_ok() => (),
            _ => return false,
        }
        fields = match rest {
            [] => break,
            [",", tail @ ..] => tail,
            _ => return false,
        };
    }
    seen.contains("type") && seen.contains("behavior")
}

// Match a deduplicate / insert-before-MATCH sequence as one operation.
// Matching tokens rather than substrings keeps comments and strings opaque.
fn insert_before_match(arg: &str, statements: &[&[&str]]) -> bool {
    // Only the local variable names and the two string literals may vary.
    const PATTERN: &str = r#"
        const _list = (_arg.rules || []).filter(_a => !_a.startsWith(_prefix))
        const _index = _list.findIndex(_b => _b.trim().toUpperCase().startsWith("MATCH,"))
        _list.splice(_index < 0 ? _list.length : _index, 0, _rule)
        _arg.rules = _list
    "#;
    let mut names = std::collections::HashMap::from([("_arg", arg)]);
    let mut prefix = None;
    for (pattern, actual) in PATTERN.trim().lines().zip(statements) {
        let Some(expected) = tokens(pattern) else {
            return false;
        };
        if actual.len() != expected.len() {
            return false;
        }
        for (token, &value) in expected.into_iter().zip(*actual) {
            match token {
                "_prefix" => {
                    let Some(s) = literal(value) else {
                        return false;
                    };
                    if !s.starts_with("RULE-SET,") || !s.ends_with(',') {
                        return false;
                    }
                    prefix = Some(s);
                }
                "_rule" => {
                    if !literal(value)
                        .zip(prefix)
                        .is_some_and(|(s, p)| s.starts_with(p) && s.len() > p.len())
                    {
                        return false;
                    }
                }
                name if name.starts_with('_') => {
                    if !identifier(value) || *names.entry(name).or_insert(value) != value {
                        return false;
                    }
                }
                fixed
                    if fixed == value
                        || literal(fixed).is_some_and(|s| literal(value) == Some(s)) =>
                {
                    ()
                }
                _ => return false,
            }
        }
    }
    names["_list"] != names["_index"] && names["_list"] != arg && names["_index"] != arg
}

fn identifier(s: &str) -> bool {
    s.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
}

fn supported(text: &str) -> bool {
    if text.len() > 64 * 1024 || text.contains(['\u{2028}', '\u{2029}', '\0']) {
        return false;
    }
    let Some(program) = tokens(text) else {
        return false;
    };
    let program = program.strip_suffix(&[";"]).unwrap_or(&program);
    let (arg, body) = match program {
        ["function", "main", "(", arg, ")", "{", body @ .., "}"]
        | ["const" | "let" | "var", "main", "=", "(", arg, ")", "=>", "{", body @ .., "}"]
        | ["const" | "let" | "var", "main", "=", arg, "=>", "{", body @ .., "}"] => (*arg, body),
        _ => return false,
    };
    if !identifier(arg) {
        return false;
    }
    let body = body.strip_suffix(&[";"]).unwrap_or(body);
    let Some(body) = body.strip_suffix(&["return", arg]) else {
        return false;
    };
    // A newline immediately after return would trigger JS semicolon insertion.
    if !text
        .rsplit_once("return")
        .is_some_and(|(_, s)| s.trim_start_matches([' ', '\t']).starts_with(arg))
    {
        return false;
    }
    if body.is_empty() {
        return true;
    }
    let Some(body) = body.strip_suffix(&[";"]) else {
        return false;
    };
    let statements: Vec<_> = body.split(|s| *s == ";").collect();
    let mut rest = statements.as_slice();
    while let Some((&stmt, tail)) = rest.split_first() {
        if stmt.first() == Some(&"const") {
            if rest.len() < 4 || !insert_before_match(arg, &rest[..4]) {
                return false;
            }
            rest = &rest[4..];
            continue;
        }
        rest = tail;
        match stmt {
            [a, ".", "rules", "=", b, ".", "rules", "||", "[", "]"] if *a == arg && *b == arg => (),
            [a, ".", "rules", ".", "push" | "unshift", "(", rule, ")"]
            | [a, "[", "\"rules\"" | "'rules'", "]", ".", "push" | "unshift", "(", rule, ")"]
                if *a == arg && literal(rule).is_some_and(|s| s.contains(',')) =>
            {
                ()
            }
            [a, "[", key, "]", "=", b, "[", other, "]", "||", "{", "}"]
                if *a == arg
                    && *b == arg
                    && literal(key) == Some("rule-providers")
                    && literal(other) == literal(key) =>
            {
                ()
            }
            [a, "[", key, "]", "[", name, "]", "=", "{", fields @ .., "}"]
                if *a == arg
                    && literal(key) == Some("rule-providers")
                    && literal(name).is_some_and(|s| {
                        !s.is_empty() && !matches!(s, "__proto__" | "constructor" | "prototype")
                    })
                    && provider(fields) =>
            {
                ()
            }
            [a, ".", "rules", "=", "[", rule, ",", ".", ".", ".", b, ".", "rules", "]"]
                if *a == arg && *b == arg && literal(rule).is_some_and(|s| s.contains(',')) =>
            {
                ()
            }
            _ => return false,
        }
    }
    true
}
