use std::{fs, io::Write, path::Path};
use tauri::AppHandle;
use tauri_plugin_global_shortcut::{GlobalShortcutExt, Modifiers, Shortcut};

const CONFLICT: &str = "快捷键被占用或系统不支持，请选择其他组合";
const SAVE_ERROR: &str = "无法保存快捷键，请检查本机数据目录权限";
const FILE: &str = "shortcut.txt";

#[derive(Default)]
pub struct Binding {
    pub value: String,
    pub error: Option<String>,
    active: Option<Shortcut>,
}

fn parse(value: &str) -> Result<Shortcut, String> {
    let invalid = "请使用带 Command、Ctrl 或 Alt 的组合键";
    if value.len() > 96 || value.chars().any(char::is_control) {
        return Err(invalid.into());
    }
    let key = value.parse::<Shortcut>().map_err(|_| invalid)?;
    if !key
        .mods
        .intersects(Modifiers::ALT | Modifiers::CONTROL | Modifiers::SUPER)
    {
        return Err(invalid.into());
    }
    Ok(key)
}

impl Binding {
    pub fn load(&mut self, app: &AppHandle, root: &Path) {
        match fs::read_to_string(root.join(FILE)) {
            Ok(value) if !value.is_empty() => {
                self.value = value;
                match parse(&self.value).and_then(|key| {
                    app.global_shortcut()
                        .register(key)
                        .map_err(|_| CONFLICT.to_owned())?;
                    Ok(key)
                }) {
                    Ok(key) => self.active = Some(key),
                    Err(error) => self.error = Some(error),
                }
            }
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                self.error = Some("无法读取已保存的快捷键".into())
            }
            _ => {}
        }
    }

    pub fn set(&mut self, app: &AppHandle, root: &Path, value: &str) -> Result<(), String> {
        let next = if value.is_empty() {
            None
        } else {
            Some(parse(value)?)
        };
        let mut file = tempfile::NamedTempFile::new_in(root).map_err(|_| SAVE_ERROR)?;
        file.write_all(value.as_bytes())
            .and_then(|_| file.as_file().sync_all())
            .map_err(|_| SAVE_ERROR)?;
        let keys = app.global_shortcut();
        // Reserve the new combination first. A conflict must leave the old
        // registration and on-disk preference unchanged.
        let changed = self.active != next;
        if changed {
            if let Some(key) = next {
                keys.register(key).map_err(|_| CONFLICT)?;
            }
            if let Some(old) = self.active {
                if keys.unregister(old).is_err() {
                    if let Some(key) = next {
                        let _ = keys.unregister(key);
                    }
                    return Err("无法释放原快捷键，请重试".into());
                }
            }
        }
        if file.persist(root.join(FILE)).is_err() {
            if changed {
                if let Some(key) = next {
                    let _ = keys.unregister(key);
                }
                if let Some(old) = self.active {
                    if keys.register(old).is_err() {
                        self.active = None;
                        self.error = Some(CONFLICT.into());
                        return Err("保存失败，原快捷键已被占用，请重新设置".into());
                    }
                }
            }
            return Err(SAVE_ERROR.into());
        }
        self.value = value.into();
        self.error = None;
        self.active = next;
        Ok(())
    }
}
